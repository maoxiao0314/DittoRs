use std::collections::BTreeMap;

use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    },
};

use crate::{Error, Hotkey, Result, pump::conflict};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Binding {
    Main,
    Item(i64),
}

#[derive(Default)]
pub(crate) struct Bindings {
    next: i32,
    entries: BTreeMap<i32, (Binding, Hotkey)>,
}

impl Bindings {
    pub fn lookup(&self, id: usize, chord: isize) -> Option<Binding> {
        let &(binding, key) = self.entries.get(&i32::try_from(id).ok()?)?;
        let chord = chord as u32;
        (key.vk == chord >> 16 && key.modifiers == chord & 0xffff & !MOD_NOREPEAT.0)
            .then_some(binding)
    }

    fn allocate(&mut self) -> Result<i32> {
        // Windows reserves IDs from 0xc000 up. Avoid immediate reuse in case of queued WM_HOTKEYs.
        for _ in 1..=0xbfff {
            self.next = self.next % 0xbfff + 1;
            if !self.entries.contains_key(&self.next) {
                return Ok(self.next);
            }
        }
        Err(Error::Invalid("全局热键数量已达上限"))
    }

    pub fn replace(&mut self, hwnd: HWND, binding: Binding, key: Option<Hotkey>) -> Result<()> {
        let mut previous = None;
        for (&id, &(owner, registered)) in &self.entries {
            if owner == binding {
                if Some(registered) == key {
                    return Ok(());
                }
                previous = Some(id);
            } else if Some(registered) == key {
                let name = match owner {
                    Binding::Main => "主窗口".into(),
                    Binding::Item(id) => format!("条目 #{id}"),
                };
                return Err(Error::Config(format!(
                    "{registered} 已绑定到{name}，原绑定保持不变"
                )));
            }
        }

        // Keep the old registration alive until Windows has granted a distinct replacement.
        let mut replacement = None;
        if let Some(key) = key {
            let id = self.allocate()?;
            // SAFETY: Only the window's owner thread makes changes, using a fresh application ID.
            unsafe {
                RegisterHotKey(
                    Some(hwnd),
                    id,
                    HOT_KEY_MODIFIERS(key.modifiers) | MOD_NOREPEAT,
                    key.vk,
                )
            }
            .map_err(|error| Error::Config(format!("{} ({:?})", conflict(key), error.code())))?;
            replacement = Some((id, key));
        }
        if let Some(old) = previous {
            // SAFETY: The previous registration belongs to this window and message thread.
            if let Err(error) = unsafe { UnregisterHotKey(Some(hwnd), old) } {
                if let Some((id, _)) = replacement {
                    // SAFETY: Roll back only the registration made above.
                    unsafe {
                        let _ = UnregisterHotKey(Some(hwnd), id);
                    }
                }
                return Err(error.into());
            }
            self.entries.remove(&old);
        }
        if let Some((id, key)) = replacement {
            self.entries.insert(id, (binding, key));
        }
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
