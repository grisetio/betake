mod dropdown;
mod handoff;
mod planned;
mod segments;
mod step;
mod text;

use std::fmt;

use thiserror::Error;

pub use dropdown::{dropdown_keys, typeahead_prefix};
pub use handoff::{HeldKeys, PasteChord};
pub use segments::{
    Segment, SegmentError, SegmentFacts, SegmentFault, SegmentedKind, segment_keys,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    key: &'static str,
    code: &'static str,
    key_code: u16,
    location: u8,
    shift: bool,
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

struct Physical {
    plain: Key,
    shifted: Key,
}

macro_rules! physical {
    ($(($plain:literal, $shifted:literal, $code:literal, $key_code:literal)),* $(,)?) => {
        [$(Physical {
            plain: Key {
                key: $plain,
                code: $code,
                key_code: $key_code,
                location: 0,
                shift: false,
            },
            shifted: Key {
                key: $shifted,
                code: $code,
                key_code: $key_code,
                location: 0,
                shift: true,
            },
        }),*]
    };
}

const LETTERS: [Physical; 26] = physical![
    ("a", "A", "KeyA", 65),
    ("b", "B", "KeyB", 66),
    ("c", "C", "KeyC", 67),
    ("d", "D", "KeyD", 68),
    ("e", "E", "KeyE", 69),
    ("f", "F", "KeyF", 70),
    ("g", "G", "KeyG", 71),
    ("h", "H", "KeyH", 72),
    ("i", "I", "KeyI", 73),
    ("j", "J", "KeyJ", 74),
    ("k", "K", "KeyK", 75),
    ("l", "L", "KeyL", 76),
    ("m", "M", "KeyM", 77),
    ("n", "N", "KeyN", 78),
    ("o", "O", "KeyO", 79),
    ("p", "P", "KeyP", 80),
    ("q", "Q", "KeyQ", 81),
    ("r", "R", "KeyR", 82),
    ("s", "S", "KeyS", 83),
    ("t", "T", "KeyT", 84),
    ("u", "U", "KeyU", 85),
    ("v", "V", "KeyV", 86),
    ("w", "W", "KeyW", 87),
    ("x", "X", "KeyX", 88),
    ("y", "Y", "KeyY", 89),
    ("z", "Z", "KeyZ", 90),
];

const SYMBOLS: [Physical; 21] = physical![
    ("0", ")", "Digit0", 48),
    ("1", "!", "Digit1", 49),
    ("2", "@", "Digit2", 50),
    ("3", "#", "Digit3", 51),
    ("4", "$", "Digit4", 52),
    ("5", "%", "Digit5", 53),
    ("6", "^", "Digit6", 54),
    ("7", "&", "Digit7", 55),
    ("8", "*", "Digit8", 56),
    ("9", "(", "Digit9", 57),
    ("-", "_", "Minus", 173),
    ("=", "+", "Equal", 61),
    ("[", "{", "BracketLeft", 219),
    ("]", "}", "BracketRight", 221),
    ("\\", "|", "Backslash", 220),
    (";", ":", "Semicolon", 59),
    ("'", "\"", "Quote", 222),
    (",", "<", "Comma", 188),
    (".", ">", "Period", 190),
    ("/", "?", "Slash", 191),
    ("`", "~", "Backquote", 192),
];

const fn letter(lowercase: u8) -> Key {
    LETTERS[(lowercase - b'a') as usize].plain
}

const NAMED: [Key; 30] = [
    Key::ENTER,
    Key::TAB,
    Key::ESCAPE,
    Key::BACKSPACE,
    Key::DELETE,
    Key::INSERT,
    Key::HOME,
    Key::END,
    Key::PAGE_UP,
    Key::PAGE_DOWN,
    Key::ARROW_LEFT,
    Key::ARROW_UP,
    Key::ARROW_RIGHT,
    Key::ARROW_DOWN,
    Key::SHIFT,
    Key::CONTROL,
    Key::ALT,
    Key::META,
    Key::named("F1", 112),
    Key::named("F2", 113),
    Key::named("F3", 114),
    Key::named("F4", 115),
    Key::named("F5", 116),
    Key::named("F6", 117),
    Key::named("F7", 118),
    Key::named("F8", 119),
    Key::named("F9", 120),
    Key::named("F10", 121),
    Key::named("F11", 122),
    Key::named("F12", 123),
];

const SPACE_NAME: &str = "Space";
const ALIASES: [(&str, Key); 8] = [
    ("Esc", Key::ESCAPE),
    ("Return", Key::ENTER),
    ("Up", Key::ARROW_UP),
    ("Down", Key::ARROW_DOWN),
    ("Left", Key::ARROW_LEFT),
    ("Right", Key::ARROW_RIGHT),
    ("Ctrl", Key::CONTROL),
    ("Option", Key::ALT),
];
const COMMAND_ALIASES: [&str; 3] = ["Cmd", "Command", "ControlOrMeta"];

const ARROWS: &[&str] = &["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"];
const VERTICAL: &[&str] = &["ArrowUp", "ArrowDown"];
const PAGE: &[&str] = &["Home", "End", "PageUp", "PageDown"];
const LINE_ENDS: &[&str] = &["Home", "End"];
const DELETES: &[&str] = &["Backspace", "Delete"];
const EDIT_COMMANDS: &[&str] = &["a", "z", "c", "x"];
const REDO: &[&str] = &["z"];

impl Key {
    pub const ENTER: Self = Self::named("Enter", 13);
    pub const TAB: Self = Self::named("Tab", 9);
    pub const ESCAPE: Self = Self::named("Escape", 27);
    pub const BACKSPACE: Self = Self::named("Backspace", 8);
    pub const DELETE: Self = Self::named("Delete", 46);
    pub const INSERT: Self = Self::named("Insert", 45);
    pub const HOME: Self = Self::named("Home", 36);
    pub const END: Self = Self::named("End", 35);
    pub const PAGE_UP: Self = Self::named("PageUp", 33);
    pub const PAGE_DOWN: Self = Self::named("PageDown", 34);
    pub const ARROW_LEFT: Self = Self::named("ArrowLeft", 37);
    pub const ARROW_UP: Self = Self::named("ArrowUp", 38);
    pub const ARROW_RIGHT: Self = Self::named("ArrowRight", 39);
    pub const ARROW_DOWN: Self = Self::named("ArrowDown", 40);
    pub const CAPS_LOCK: Self = Self::named("CapsLock", 20);
    pub const SPACE: Self = Self {
        key: " ",
        code: SPACE_NAME,
        key_code: 32,
        location: 0,
        shift: false,
    };
    pub const SHIFT: Self = Self::modifier("Shift", "ShiftLeft", 16);
    pub const CONTROL: Self = Self::modifier("Control", "ControlLeft", 17);
    pub const ALT: Self = Self::modifier("Alt", "AltLeft", 18);
    pub const META: Self = Self::modifier("Meta", "MetaLeft", 224);

    const fn named(name: &'static str, key_code: u16) -> Self {
        Self {
            key: name,
            code: name,
            key_code,
            location: 0,
            shift: false,
        }
    }

    const fn modifier(key: &'static str, code: &'static str, key_code: u16) -> Self {
        Self {
            key,
            code,
            key_code,
            location: 1,
            shift: false,
        }
    }

    #[must_use]
    pub fn printable(character: char) -> Option<Self> {
        match character {
            ' ' => Some(Self::SPACE),
            '\n' | '\r' => Some(Self::ENTER),
            '\t' => Some(Self::TAB),
            other if !other.is_ascii() => None,
            _ => LETTERS
                .iter()
                .chain(&SYMBOLS)
                .flat_map(|physical| [physical.plain, physical.shifted])
                .find(|key| key.key.chars().eq([character])),
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        self.key
    }

    #[must_use]
    pub const fn code(self) -> &'static str {
        self.code
    }

    #[must_use]
    pub const fn key_code(self) -> u16 {
        self.key_code
    }

    #[must_use]
    pub const fn location(self) -> u8 {
        self.location
    }

    #[must_use]
    pub const fn needs_shift(self) -> bool {
        self.shift
    }

    #[must_use]
    pub fn is_modifier(self) -> bool {
        matches!(self.key, "Shift" | "Control" | "Alt" | "Meta")
    }

    fn types_a_character(self) -> bool {
        self.key != Self::SPACE.key && self.key.chars().count() == 1
    }

    fn shifted(self) -> Option<Self> {
        LETTERS
            .iter()
            .chain(&SYMBOLS)
            .find(|physical| physical.plain.key == self.key)
            .map(|physical| physical.shifted)
    }

    fn named_exactly(name: &str) -> Option<Self> {
        if name == SPACE_NAME {
            return Some(Self::SPACE);
        }
        NAMED.iter().copied().find(|key| key.key == name)
    }

    fn of_one_character(name: &str) -> Option<Self> {
        let mut characters = name.chars();
        let (Some(character), None) = (characters.next(), characters.next()) else {
            return None;
        };
        Self::printable(character).or_else(|| {
            let mut lowered = character.to_lowercase();
            match (lowered.next(), lowered.next()) {
                (Some(lower), None) => Self::printable(lower),
                (Some(_), Some(_)) | (None, _) => None,
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    held: Vec<Key>,
    last: Key,
}

impl Chord {
    #[must_use]
    pub const fn new(held: Vec<Key>, last: Key) -> Self {
        Self { held, last }
    }

    #[must_use]
    pub fn held(&self) -> &[Key] {
        &self.held
    }

    #[must_use]
    pub const fn last(&self) -> Key {
        self.last
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = Key> + '_ {
        self.held.iter().copied().chain([self.last])
    }
}

#[derive(Clone, PartialEq, Eq, Error)]
pub enum KeyError {
    #[error("the key is empty")]
    Empty,
    #[error("unknown key: {0}")]
    Unknown(String),
    #[error(
        "{combination} needs Shift on a US keyboard; add Shift to the chord, as in {command}+Shift+z"
    )]
    ShiftUnnamed {
        combination: String,
        command: &'static str,
    },
    #[error("{0} is not an editing or caret key; the browser would handle it, not the page")]
    BrowserChord(String),
}

impl fmt::Debug for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("KeyError::Empty"),
            Self::Unknown(_) => f.write_str("KeyError::Unknown(..)"),
            Self::ShiftUnnamed { command, .. } => f
                .debug_struct("KeyError::ShiftUnnamed")
                .field("command", command)
                .finish_non_exhaustive(),
            Self::BrowserChord(_) => f.write_str("KeyError::BrowserChord(..)"),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Modifiers {
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
}

impl Modifiers {
    fn of(held: &[Key]) -> Option<Self> {
        let mut modifiers = Self::default();
        for key in held {
            match key.key {
                "Shift" => modifiers.shift = true,
                "Control" => modifiers.control = true,
                "Alt" => modifiers.alt = true,
                "Meta" => modifiers.meta = true,
                _ => return None,
            }
        }
        Some(modifiers)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Editing {
    Macos,
    Linux,
}

impl Editing {
    #[must_use]
    pub const fn command(self) -> Key {
        match self {
            Self::Macos => Key::META,
            Self::Linux => Key::CONTROL,
        }
    }

    #[must_use]
    pub const fn select_all(self) -> [Key; 2] {
        [self.command(), letter(b'a')]
    }

    #[must_use]
    pub const fn paste(self) -> [Key; 2] {
        [self.command(), letter(b'v')]
    }

    #[must_use]
    pub const fn to_end(self) -> [Key; 2] {
        match self {
            Self::Macos => [Key::META, Key::ARROW_DOWN],
            Self::Linux => [Key::CONTROL, Key::END],
        }
    }

    #[must_use]
    pub const fn clear_segments(self) -> [Key; 2] {
        [self.command(), Key::BACKSPACE]
    }

    pub fn key_named(self, name: &str) -> Result<Key, KeyError> {
        if COMMAND_ALIASES.contains(&name) {
            return Ok(self.command());
        }
        ALIASES
            .iter()
            .find(|(alias, _)| *alias == name)
            .map(|(_, key)| *key)
            .or_else(|| Key::named_exactly(name))
            .or_else(|| Key::of_one_character(name))
            .ok_or_else(|| KeyError::Unknown(name.to_owned()))
    }

    pub fn chord_named(self, combination: &str) -> Result<Chord, KeyError> {
        if combination.is_empty() {
            return Err(KeyError::Empty);
        }
        let names: Vec<&str> = if combination == "+" {
            vec!["+"]
        } else if let Some(before) = combination.strip_suffix("++") {
            before.split('+').chain(["+"]).collect()
        } else {
            combination.split('+').collect()
        };
        if names.iter().any(|name| name.is_empty()) {
            return Err(KeyError::Unknown(combination.to_owned()));
        }
        let mut held = names
            .iter()
            .map(|name| self.key_named(name))
            .collect::<Result<Vec<Key>, KeyError>>()?;
        let Some(mut last) = held.pop() else {
            return Err(KeyError::Unknown(combination.to_owned()));
        };
        let holds = |modifier: Key| held.iter().any(|key| key.key == modifier.key);
        if last.shift && !holds(Key::SHIFT) {
            if holds(self.command()) || holds(Key::ALT) {
                return Err(KeyError::ShiftUnnamed {
                    combination: combination.to_owned(),
                    command: self.command().key,
                });
            }
            held.push(Key::SHIFT);
        } else if holds(Key::SHIFT) {
            last = last.shifted().unwrap_or(last);
        }
        Ok(Chord { held, last })
    }

    #[must_use]
    pub fn page_safe(self, chord: &Chord) -> bool {
        let last = chord.last;
        let Some(modifiers) = Modifiers::of(&chord.held) else {
            return false;
        };
        if last.is_modifier() {
            return false;
        }
        let typable = !(modifiers.control || modifiers.alt || modifiers.meta);
        if typable && last.types_a_character() {
            return true;
        }
        let name = if last.types_a_character() {
            last.key.to_ascii_lowercase()
        } else {
            last.key.to_owned()
        };
        self.safe_with(modifiers)
            .iter()
            .any(|group| group.contains(&name.as_str()))
    }

    pub fn page_chord(self, combination: &str) -> Result<Chord, KeyError> {
        let chord = self.chord_named(combination)?;
        if self.page_safe(&chord) {
            Ok(chord)
        } else {
            Err(KeyError::BrowserChord(combination.to_owned()))
        }
    }

    fn safe_with(self, modifiers: Modifiers) -> &'static [&'static [&'static str]] {
        let Modifiers {
            shift,
            control,
            alt,
            meta,
        } = modifiers;
        match (self, shift, control, alt, meta) {
            (Self::Macos | Self::Linux, false, false, false, false) => {
                &[&["Tab", "Enter", "Escape", " "], ARROWS, PAGE, DELETES]
            }
            (Self::Macos | Self::Linux, true, false, false, false) => {
                &[&["Tab", "Enter", " "], ARROWS, PAGE, DELETES]
            }
            (Self::Macos, false, false, false, true) => &[EDIT_COMMANDS, VERTICAL, DELETES],
            (Self::Macos, true, false, false, true) => &[REDO, VERTICAL],
            (Self::Macos, false, false, true, false) => &[ARROWS, DELETES],
            (Self::Macos, true, false, true, false) => &[ARROWS],
            (Self::Linux, false, true, false, false) => {
                &[EDIT_COMMANDS, ARROWS, LINE_ENDS, DELETES]
            }
            (Self::Linux, true, true, false, false) => &[REDO, ARROWS, LINE_ENDS],
            (Self::Macos | Self::Linux, _, _, _, _) => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_key_payloads_and_page_field_values() {
        let secret_key = Editing::Macos.key_named("q").unwrap();
        let mut held = HeldKeys::default();
        assert!(held.press(Editing::Macos, secret_key));
        let chord = Editing::Macos.chord_named("Shift+q").unwrap();
        let paste = held.paste_chord(Editing::Macos);
        let unknown = KeyError::Unknown("SecretKey".to_owned());
        let shift = KeyError::ShiftUnnamed {
            combination: "Meta+Secret".to_owned(),
            command: "Meta",
        };
        let browser = KeyError::BrowserChord("Meta+Secret".to_owned());
        let facts = SegmentFacts {
            kind: SegmentedKind::Date,
            value: "2026-11-24".to_owned(),
            minimum: Some("1999-01-01".to_owned()),
            default: Some("2000-02-02".to_owned()),
            step: Some("1".to_owned()),
            minutes: vec![Segment::Year, Segment::Month, Segment::Day],
            seconds: vec![Segment::Year, Segment::Month, Segment::Day],
        };

        for shown in [
            format!("{secret_key:?}"),
            format!("{held:?}"),
            format!("{chord:?}"),
            format!("{paste:?}"),
        ] {
            assert!(!shown.contains("KeyQ"), "{shown}");
            assert!(!shown.contains("\"q\""), "{shown}");
        }
        assert!(format!("{held:?}").contains("count: 1"));
        assert!(!format!("{unknown:?}").contains("SecretKey"));
        assert!(unknown.to_string().contains("SecretKey"));
        assert!(!format!("{shift:?}").contains("Secret"));
        assert!(shift.to_string().contains("Meta+Secret"));
        assert!(!format!("{browser:?}").contains("Secret"));
        assert!(browser.to_string().contains("Meta+Secret"));

        let facts_debug = format!("{facts:?}");
        for hidden in ["2026-11-24", "1999-01-01", "2000-02-02"] {
            assert!(!facts_debug.contains(hidden), "{facts_debug}");
        }
        assert!(facts_debug.contains("Date"));
    }
}
