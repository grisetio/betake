use std::fmt;

use super::{Chord, Editing, Key, KeyError};

const VIEWER_COMMAND: &str = "Meta";

impl Editing {
    pub fn handoff_key(self, name: &str) -> Result<Key, KeyError> {
        if name == VIEWER_COMMAND {
            Ok(self.command())
        } else if name == Key::CAPS_LOCK.key() {
            Ok(Key::CAPS_LOCK)
        } else {
            self.key_named(name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteChord {
    pub released: Vec<Key>,
    pub keys: Vec<Key>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct HeldKeys {
    keys: Vec<Key>,
}

impl fmt::Debug for HeldKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeldKeys")
            .field("count", &self.keys.len())
            .finish()
    }
}

impl HeldKeys {
    #[must_use]
    pub fn modifiers(&self) -> Vec<Key> {
        self.keys
            .iter()
            .copied()
            .filter(|key| key.is_modifier())
            .collect()
    }

    #[must_use]
    pub fn browser_shortcut(&self, editing: Editing, key: Key) -> bool {
        let modifiers = self.modifiers();
        let holds = |modifier: Key| modifiers.contains(&modifier);
        let (meta, control) = (holds(Key::META), holds(Key::CONTROL));
        if key.is_modifier() || !(meta || control) {
            return false;
        }
        if control && !meta && holds(Key::ALT) {
            return false;
        }
        !editing.page_safe(&Chord::new(modifiers, key))
    }

    #[must_use]
    pub fn press(&mut self, editing: Editing, key: Key) -> bool {
        if self.browser_shortcut(editing, key) {
            return false;
        }
        match self.keys.iter_mut().find(|held| held.code() == key.code()) {
            Some(held) => *held = key,
            None => self.keys.push(key),
        }
        true
    }

    #[must_use]
    pub fn release(&mut self, key: Key) -> bool {
        let held = self.keys.len();
        self.keys.retain(|other| other.code() != key.code());
        self.keys.len() < held
    }

    #[must_use]
    pub fn paste_chord(&self, editing: Editing) -> PasteChord {
        let modifiers = self.modifiers();
        let command = editing.command();
        let released: Vec<Key> = modifiers
            .iter()
            .copied()
            .filter(|modifier| *modifier != command)
            .collect();
        let [_, paste] = editing.paste();
        let keys = if released.len() < modifiers.len() {
            vec![paste]
        } else {
            vec![command, paste]
        };
        PasteChord { released, keys }
    }
}
