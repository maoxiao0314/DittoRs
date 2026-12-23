use std::collections::BTreeMap;

use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    },
};

use crate::{Config, Error, Hotkey, Keymap, Result, Shortcut, i18n, pump::conflict};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Binding {
    Main,
    Queue,
    Plain,
    Pause,
    Item(i64),
}

#[derive(Default)]
pub(crate) struct Bindings {
    next: i32,
    pub keymap: Option<Keymap>,
    entries: BTreeMap<i32, (Binding, Hotkey)>,
}

impl Bindings {
    pub fn lookup(&self, id: usize, chord: isize) -> Option<Binding> {
        let &(binding, key) = self.entries.get(&i32::try_from(id).ok()?)?;
        let chord = chord as u32;
        (key.vk == chord >> 16 && key.modifiers == chord & 0xffff & !MOD_NOREPEAT.0)
            .then_some(binding)
    }

    fn allocate(&mut self, staged: &[i32]) -> Result<i32> {
        // Windows reserves IDs from 0xc000 up. Avoid immediate reuse in case of queued WM_HOTKEYs.
        for _ in 1..=0xbfff {
            self.next = self.next % 0xbfff + 1;
            if !self.entries.contains_key(&self.next) && !staged.contains(&self.next) {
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
        [
            (Binding::Main, Some(config.hotkey)),
            (Binding::Queue, Some(config.queue_hotkey)),
            (Binding::Plain, config.plain_hotkey),
            (Binding::Pause, config.pause_hotkey),
        ]
    }

    pub fn reload(&mut self, hwnd: HWND, config: &Config) -> Result<()> {
        for &(binding, key) in self.entries.values() {
            if let Binding::Item(id) = binding
                && config.keymap.check(key).is_err()
            {
                return Err(Error::Config(i18n::bound(key, &i18n::item(id))));
            }
        }
        let changes = Self::globals(config);
        for (i, (_, key)) in changes.iter().enumerate() {
            if key.is_some() && changes[..i].iter().any(|(_, other)| key == other) {
                return Err(Error::Invalid(i18n::same_hotkey()));
            }
        }
        self.replace_many(hwnd, &changes)?;
        self.keymap = Some(config.keymap.clone());
        Ok(())
    }

    fn replace_many(&mut self, hwnd: HWND, changes: &[(Binding, Option<Hotkey>)]) -> Result<()> {
        let mut old = Vec::new();
        for (&id, &(binding, registered)) in &self.entries {
            if changes.iter().any(|&(owner, _)| owner == binding) {
                old.push((id, registered));
            } else if changes.iter().any(|&(_, key)| key == Some(registered)) {
                let name = match binding {
                    Binding::Main => i18n::popup().into(),
                    Binding::Plain => Shortcut::PlainLatest.label().into(),
                    Binding::Pause => Shortcut::Pause.label().into(),
                    Binding::Queue => i18n::queue().into(),
                    Binding::Item(id) => i18n::item(id),
                };
                return Err(Error::Config(i18n::bound(registered, &name)));
            }
        }

        // Stage every new chord before releasing any old one. Swaps only change dispatch.
        let mut staged = Vec::new();
        let mut removed = Vec::new();
        let mut next = Vec::new();
        let result = (|| -> Result<()> {
            for &(binding, key) in changes {
                let Some(key) = key else { continue };
                let id = if let Some(&(id, _)) = old.iter().find(|&&(_, k)| k == key) {
                    id
                } else {
                    let id = self.allocate(&staged)?;
                    register(hwnd, id, key)?;
                    staged.push(id);
                    id
                };
                next.push((id, (binding, key)));
            }
            for &(id, key) in &old {
                if !next.iter().any(|&(new, _)| id == new) {
                    // SAFETY: The previous registration belongs to this window and message thread.
                    unsafe { UnregisterHotKey(Some(hwnd), id)? };
                    removed.push((id, key));
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            for id in staged {
                // SAFETY: Only unregister successfully staged chords owned by this window.
                unsafe {
                    let _ = UnregisterHotKey(Some(hwnd), id);
                }
            }
            for (id, key) in removed {
                register(hwnd, id, key)?;
            }
            return Err(error);
        }
        for (id, _) in removed {
            self.entries.remove(&id);
        }
        self.entries.extend(next);
        Ok(())
    }

    pub fn clear(&mut self, hwnd: HWND) {
        for &id in self.entries.keys() {
            // SAFETY: Called by the window owner before destroying the listener.
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
        self.entries.clear();
    }
}

fn register(hwnd: HWND, id: i32, key: Hotkey) -> Result<()> {
    // SAFETY: The window's owner thread registers an unused application ID.
    unsafe {
        RegisterHotKey(
            Some(hwnd),
            id,
            HOT_KEY_MODIFIERS(key.modifiers) | MOD_NOREPEAT,
            key.vk,
        )
    }
    .map_err(|error| Error::Config(format!("{} ({:?})", conflict(key), error.code())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_checks_both_registration_and_chord() {
        let key = "Ctrl+Alt+F23".parse::<Hotkey>().unwrap();
        let mut bindings = Bindings::default();
        let chord = ((key.vk << 16) | key.modifiers) as isize;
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
