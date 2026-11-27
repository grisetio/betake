use std::fmt;
use std::str::Chars;

use crate::backend::{KeyEvent, KeyEventKind, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Key {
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
    pub(crate) const ENTER: Self = Self::named("Enter", 13);
    pub(crate) const TAB: Self = Self::named("Tab", 9);
    pub(crate) const ESCAPE: Self = Self::named("Escape", 27);
    pub(crate) const BACKSPACE: Self = Self::named("Backspace", 8);
    pub(crate) const DELETE: Self = Self::named("Delete", 46);
    pub(crate) const INSERT: Self = Self::named("Insert", 45);
    pub(crate) const HOME: Self = Self::named("Home", 36);
    pub(crate) const END: Self = Self::named("End", 35);
    pub(crate) const PAGE_UP: Self = Self::named("PageUp", 33);
    pub(crate) const PAGE_DOWN: Self = Self::named("PageDown", 34);
    pub(crate) const ARROW_LEFT: Self = Self::named("ArrowLeft", 37);
    pub(crate) const ARROW_UP: Self = Self::named("ArrowUp", 38);
    pub(crate) const ARROW_RIGHT: Self = Self::named("ArrowRight", 39);
    pub(crate) const ARROW_DOWN: Self = Self::named("ArrowDown", 40);
    pub(crate) const SPACE: Self = Self {
        key: " ",
        code: SPACE_NAME,
        key_code: 32,
        location: 0,
        shift: false,
    };
    pub(crate) const SHIFT: Self = Self::modifier("Shift", "ShiftLeft", 16);
    pub(crate) const CONTROL: Self = Self::modifier("Control", "ControlLeft", 17);
    pub(crate) const ALT: Self = Self::modifier("Alt", "AltLeft", 18);
    pub(crate) const META: Self = Self::modifier("Meta", "MetaLeft", 224);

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

    pub(crate) fn printable(character: char) -> Option<Self> {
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

    pub(crate) const fn key(self) -> &'static str {
        self.key
    }

    pub(crate) const fn code(self) -> &'static str {
        self.code
    }

    pub(crate) const fn key_code(self) -> u16 {
        self.key_code
    }

    pub(crate) const fn location(self) -> u8 {
        self.location
    }

    pub(crate) const fn needs_shift(self) -> bool {
        self.shift
    }

    pub(crate) fn is_modifier(self) -> bool {
        matches!(self.key, "Shift" | "Control" | "Alt" | "Meta")
    }

    pub(crate) fn modifier_bit(self) -> u32 {
        match self.key {
            "Alt" => MOD_ALT,
            "Control" => MOD_CTRL,
            "Meta" => MOD_META,
            "Shift" => MOD_SHIFT,
            _ => 0,
        }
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

    fn unshifted(self) -> Option<Self> {
        LETTERS
            .iter()
            .chain(&SYMBOLS)
            .find(|physical| physical.shifted.key == self.key)
            .map(|physical| physical.plain)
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
pub(crate) struct Chord {
    held: Vec<Key>,
    last: Key,
}

impl Chord {
    pub(crate) const fn new(held: Vec<Key>, last: Key) -> Self {
        Self { held, last }
    }

    pub(crate) fn keys(&self) -> impl DoubleEndedIterator<Item = Key> + '_ {
        self.held.iter().copied().chain([self.last])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum KeyError {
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
pub(crate) enum Editing {
    Macos,
    Linux,
}

impl Editing {
    pub(crate) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    pub(crate) const fn command(self) -> Key {
        match self {
            Self::Macos => Key::META,
            Self::Linux => Key::CONTROL,
        }
    }

    pub(crate) fn select_all(self) -> Chord {
        Chord::new(vec![self.command()], letter(b'a'))
    }

    pub(crate) fn to_end(self) -> Chord {
        match self {
            Self::Macos => Chord::new(vec![Key::META], Key::ARROW_DOWN),
            Self::Linux => Chord::new(vec![Key::CONTROL], Key::END),
        }
    }

    pub(crate) fn key_named(self, name: &str) -> Result<Key, KeyError> {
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

    pub(crate) fn chord_named(self, combination: &str) -> Result<Chord, KeyError> {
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

    pub(crate) fn page_safe(self, chord: &Chord) -> bool {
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

    pub(crate) fn page_chord(self, combination: &str) -> Result<Chord, KeyError> {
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

fn macos_commands(key: Key, modifiers: u32) -> Vec<String> {
    let shift = modifiers & MOD_SHIFT != 0;
    let alt = modifiers & MOD_ALT != 0;
    let ctrl = modifiers & MOD_CTRL != 0;
    let meta = modifiers & MOD_META != 0;
    let lower = key.key.to_ascii_lowercase();
    let command = match (meta, ctrl, alt, shift, lower.as_str()) {
        (true, false, false, false, "a") => Some("selectAll"),
        (true, false, false, false, "c") => Some("copy"),
        (true, false, false, false, "x") => Some("cut"),
        (true, false, false, false, "v") => Some("paste"),
        (true, false, false, false, "z") => Some("undo"),
        (true, false, false, true, "z") => Some("redo"),
        (true, false, false, false, "arrowup") => Some("moveToBeginningOfDocument"),
        (true, false, false, false, "arrowdown") => Some("moveToEndOfDocument"),
        (true, false, false, true, "arrowup") => {
            Some("moveToBeginningOfDocumentAndModifySelection")
        }
        (true, false, false, true, "arrowdown") => Some("moveToEndOfDocumentAndModifySelection"),
        (true, false, false, false, "arrowleft") => Some("moveToBeginningOfLine"),
        (true, false, false, false, "arrowright") => Some("moveToEndOfLine"),
        (true, false, false, true, "arrowleft") => Some("moveToBeginningOfLineAndModifySelection"),
        (true, false, false, true, "arrowright") => Some("moveToEndOfLineAndModifySelection"),
        (true, false, false, false, "backspace") => Some("deleteToBeginningOfLine"),
        (true, false, false, false, "delete") => Some("deleteToEndOfLine"),
        (false, false, true, false, "arrowleft") => Some("moveWordBackward"),
        (false, false, true, false, "arrowright") => Some("moveWordForward"),
        (false, false, true, true, "arrowleft") => Some("moveWordBackwardAndModifySelection"),
        (false, false, true, true, "arrowright") => Some("moveWordForwardAndModifySelection"),
        (false, false, true, false, "backspace") => Some("deleteWordBackward"),
        (false, false, true, false, "delete") => Some("deleteWordForward"),
        _ => None,
    };
    command.into_iter().map(str::to_owned).collect()
}

pub(crate) fn key_down(key: Key, modifiers: u32, editing: Editing) -> KeyEvent {
    let command_held = modifiers & (MOD_ALT | MOD_CTRL | MOD_META) != 0;
    let commands = if editing == Editing::Macos && command_held {
        macos_commands(key, modifiers)
    } else {
        Vec::new()
    };
    let (kind, text, unmodified_text) = if command_held {
        (KeyEventKind::RawDown, None, None)
    } else if key == Key::ENTER {
        (
            KeyEventKind::Down,
            Some("\r".to_owned()),
            Some("\r".to_owned()),
        )
    } else if key.key.chars().count() == 1 {
        let unmodified = key.unshifted().map_or(key.key, Key::key);
        (
            KeyEventKind::Down,
            Some(key.key.to_owned()),
            Some(unmodified.to_owned()),
        )
    } else {
        (KeyEventKind::RawDown, None, None)
    };
    KeyEvent {
        kind,
        key: key.key().to_owned(),
        code: key.code().to_owned(),
        key_code: key.key_code(),
        location: key.location(),
        modifiers,
        text,
        unmodified_text,
        commands,
    }
}

pub(crate) fn key_up(key: Key, modifiers: u32) -> KeyEvent {
    KeyEvent {
        kind: KeyEventKind::Up,
        key: key.key().to_owned(),
        code: key.code().to_owned(),
        key_code: key.key_code(),
        location: key.location(),
        modifiers,
        text: None,
        unmodified_text: None,
        commands: Vec::new(),
    }
}

#[cfg(test)]
pub(crate) fn chord_events(chord: &Chord, editing: Editing) -> Vec<KeyEvent> {
    let mut events = Vec::new();
    let mut held = 0u32;
    for key in chord.keys() {
        held |= key.modifier_bit();
        events.push(key_down(key, held, editing));
    }
    for key in chord.keys().rev() {
        held &= !key.modifier_bit();
        events.push(key_up(key, held));
    }
    events
}

const NOON: u32 = 12;
const FRACTION_DIGITS: u32 = 3;
const MS_PER_SECOND: u32 = 1_000;
const MS_PER_MINUTE: u32 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SegmentedKind {
    Date,
    Time,
    DatetimeLocal,
}

impl SegmentedKind {
    pub(crate) fn named(name: &str) -> Option<Self> {
        [Self::Date, Self::Time, Self::DatetimeLocal]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::DatetimeLocal => "datetime-local",
        }
    }

    const fn example(self) -> &'static str {
        match self {
            Self::Date => "2026-11-02",
            Self::Time => "14:30",
            Self::DatetimeLocal => "2026-11-02T14:30",
        }
    }

    const fn required(self) -> &'static [Segment] {
        match self {
            Self::Date => &[Segment::Year, Segment::Month, Segment::Day],
            Self::Time => &[Segment::Hour, Segment::Minute],
            Self::DatetimeLocal => &[
                Segment::Year,
                Segment::Month,
                Segment::Day,
                Segment::Hour,
                Segment::Minute,
            ],
        }
    }
}

impl fmt::Display for SegmentedKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Segment {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    DayPeriod,
}

impl Segment {
    pub(crate) fn laid_out(name: &str) -> Option<Self> {
        [
            Self::Year,
            Self::Month,
            Self::Day,
            Self::Hour,
            Self::Minute,
            Self::Second,
            Self::Millisecond,
            Self::DayPeriod,
        ]
        .into_iter()
        .find(|segment| segment.name() == name)
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Year => "year",
            Self::Month => "month",
            Self::Day => "day",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::Millisecond => "millisecond",
            Self::DayPeriod => "dayPeriod",
        }
    }
}

impl fmt::Display for Segment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SegmentError {
    #[error("a {0} input takes its value as {example}", example = .0.example())]
    Malformed(SegmentedKind),
    #[error("the {segment} {value} is outside {low} to {high}")]
    OutOfRange {
        segment: Segment,
        value: u32,
        low: u32,
        high: u32,
    },
    #[error("the {kind} input has no {segment} field; leave {segment}s out")]
    NoField {
        kind: SegmentedKind,
        segment: Segment,
    },
    #[error("the browser did not lay out the input's date and time fields")]
    Layout,
}

const LIMITS: [(Segment, u32, u32); 7] = [
    (Segment::Year, 1, 9999),
    (Segment::Month, 1, 12),
    (Segment::Day, 1, 31),
    (Segment::Hour, 0, 23),
    (Segment::Minute, 0, 59),
    (Segment::Second, 0, 59),
    (Segment::Millisecond, 0, 999),
];

#[derive(Default)]
struct Stamp {
    year: Option<u32>,
    month: Option<u32>,
    day: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
    second: Option<u32>,
    millisecond: Option<u32>,
}

impl Stamp {
    fn parsed(kind: SegmentedKind, text: &str) -> Option<Self> {
        let mut stamp = Self::default();
        let mut reader = Reader(text.trim().chars());
        match kind {
            SegmentedKind::Date => stamp.read_date(&mut reader)?,
            SegmentedKind::Time => stamp.read_time(&mut reader)?,
            SegmentedKind::DatetimeLocal => {
                stamp.read_date(&mut reader)?;
                reader.one_of(&['T', ' '])?;
                stamp.read_time(&mut reader)?;
            }
        }
        reader.0.next().is_none().then_some(stamp)
    }

    fn read_date(&mut self, reader: &mut Reader<'_>) -> Option<()> {
        self.year = Some(reader.number(4)?);
        reader.one_of(&['-'])?;
        self.month = Some(reader.number(2)?);
        reader.one_of(&['-'])?;
        self.day = Some(reader.number(2)?);
        Some(())
    }

    fn read_time(&mut self, reader: &mut Reader<'_>) -> Option<()> {
        self.hour = Some(reader.number(2)?);
        reader.one_of(&[':'])?;
        self.minute = Some(reader.number(2)?);
        if reader.one_of(&[':']).is_some() {
            self.second = Some(reader.number(2)?);
            if reader.one_of(&['.']).is_some() {
                self.millisecond = Some(reader.fraction()?);
            }
        }
        Some(())
    }

    const fn part(&self, segment: Segment) -> Option<u32> {
        match segment {
            Segment::Year => self.year,
            Segment::Month => self.month,
            Segment::Day => self.day,
            Segment::Hour => self.hour,
            Segment::Minute => self.minute,
            Segment::Second => self.second,
            Segment::Millisecond => self.millisecond,
            Segment::DayPeriod => None,
        }
    }

    fn milliseconds_past_the_minute(&self) -> u32 {
        self.second.unwrap_or(0) * MS_PER_SECOND + self.millisecond.unwrap_or(0)
    }
}

struct Reader<'a>(Chars<'a>);

impl Reader<'_> {
    fn digit(&mut self) -> Option<u32> {
        let mut ahead = self.0.clone();
        let digit = ahead.next()?.to_digit(10)?;
        self.0 = ahead;
        Some(digit)
    }

    fn number(&mut self, width: u32) -> Option<u32> {
        (0..width).try_fold(0, |number, _| Some(number * 10 + self.digit()?))
    }

    fn fraction(&mut self) -> Option<u32> {
        let mut number = self.digit()?;
        let mut width = 1;
        while width < FRACTION_DIGITS
            && let Some(digit) = self.digit()
        {
            number = number * 10 + digit;
            width += 1;
        }
        Some(number * 10_u32.pow(FRACTION_DIGITS - width))
    }

    fn one_of(&mut self, wanted: &[char]) -> Option<()> {
        let mut ahead = self.0.clone();
        let found = wanted.contains(&ahead.next()?);
        found.then(|| self.0 = ahead)
    }
}

pub(crate) struct SegmentFacts {
    pub(crate) kind: SegmentedKind,
    pub(crate) value: String,
    pub(crate) minimum: Option<String>,
    pub(crate) default: Option<String>,
    pub(crate) step: Option<String>,
    pub(crate) minutes: Vec<Segment>,
    pub(crate) seconds: Vec<Segment>,
}

impl SegmentFacts {
    pub(crate) fn resolve_segments(
        &self,
        laid_out: Option<&[String]>,
    ) -> Result<Vec<Segment>, SegmentError> {
        if let Some(names) = laid_out {
            let order: Vec<Segment> = names
                .iter()
                .filter_map(|name| Segment::laid_out(name))
                .collect();
            if self
                .kind
                .required()
                .iter()
                .all(|segment| order.contains(segment))
            {
                return Ok(order);
            }
        }
        self.segments()
    }

    pub(crate) fn segments(&self) -> Result<Vec<Segment>, SegmentError> {
        let order = match self.kind {
            SegmentedKind::Date => self.minutes.clone(),
            SegmentedKind::Time | SegmentedKind::DatetimeLocal => {
                if self.shows(Segment::Second, MS_PER_MINUTE) {
                    let mut order = self.seconds.clone();
                    if self.shows(Segment::Millisecond, MS_PER_SECOND) {
                        let second = order
                            .iter()
                            .position(|segment| *segment == Segment::Second)
                            .ok_or(SegmentError::Layout)?;
                        order.insert(second + 1, Segment::Millisecond);
                    }
                    order
                } else {
                    self.minutes.clone()
                }
            }
        };
        if self
            .kind
            .required()
            .iter()
            .all(|segment| order.contains(segment))
        {
            Ok(order)
        } else {
            Err(SegmentError::Layout)
        }
    }

    fn shows(&self, segment: Segment, unit: u32) -> bool {
        let parsed = |text: &str| Stamp::parsed(self.kind, text);
        if parsed(&self.value).is_some_and(|stamp| stamp.part(segment).is_some()) {
            return true;
        }
        let base = [&self.minimum, &self.default]
            .into_iter()
            .flatten()
            .find_map(|text| parsed(text));
        if base.is_some_and(|stamp| stamp.milliseconds_past_the_minute() % unit != 0) {
            return true;
        }
        self.step
            .as_deref()
            .and_then(|step| step.trim().parse::<f64>().ok())
            .filter(|step| step.is_finite() && *step > 0.0)
            .is_some_and(|step| {
                !((step * 1000.0).round_ties_even() as u64).is_multiple_of(u64::from(unit))
            })
    }
}

pub(crate) fn segment_keys(
    kind: SegmentedKind,
    text: &str,
    segments: &[Segment],
) -> Result<String, SegmentError> {
    let stamp = Stamp::parsed(kind, text).ok_or(SegmentError::Malformed(kind))?;
    for (segment, low, high) in LIMITS {
        if let Some(value) = stamp.part(segment)
            && !(low..=high).contains(&value)
        {
            return Err(SegmentError::OutOfRange {
                segment,
                value,
                low,
                high,
            });
        }
    }
    for segment in [Segment::Second, Segment::Millisecond] {
        let given = stamp.part(segment).is_some_and(|value| value != 0);
        if given && !segments.contains(&segment) {
            return Err(SegmentError::NoField { kind, segment });
        }
    }
    let mut keys = String::new();
    for segment in segments {
        let position = |wanted: Segment| segments.iter().position(|other| *other == wanted);
        let period = position(Segment::DayPeriod);
        let padded = |width: usize| format!("{:0width$}", stamp.part(*segment).unwrap_or(0));
        let piece = match (*segment, period) {
            (Segment::DayPeriod, _) => {
                let hour = stamp.hour.ok_or(SegmentError::Layout)?;
                if hour < NOON { "a" } else { "p" }.to_owned()
            }
            (Segment::Hour, Some(period)) => match stamp.hour.ok_or(SegmentError::Layout)? {
                0 if Some(period) < position(Segment::Hour) => "00".to_owned(),
                0 => NOON.to_string(),
                hour if hour <= NOON => format!("{hour:02}"),
                hour => format!("{:02}", hour - NOON),
            },
            (Segment::Year, _) => padded(4),
            (Segment::Millisecond, _) => padded(3),
            (Segment::Month | Segment::Day | Segment::Minute | Segment::Second, _)
            | (Segment::Hour, None) => padded(2),
        };
        keys.push_str(&piece);
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_validate_aliases_shifts_and_safety() {
        assert_eq!(
            Editing::Macos.page_chord("ControlOrMeta+a").unwrap(),
            Chord::new(vec![Key::META], letter(b'a'))
        );
        assert_eq!(
            Editing::Linux.page_chord("ControlOrMeta+a").unwrap(),
            Chord::new(vec![Key::CONTROL], letter(b'a'))
        );
        assert!(matches!(
            Editing::Macos.page_chord("Meta+l"),
            Err(KeyError::BrowserChord(_))
        ));
        assert!(matches!(
            Editing::Macos.page_chord("Meta+Z"),
            Err(KeyError::ShiftUnnamed { .. })
        ));
        assert!(matches!(
            Editing::Macos.page_chord(""),
            Err(KeyError::Empty)
        ));
        assert!(matches!(
            Editing::Macos.page_chord("Nope"),
            Err(KeyError::Unknown(_))
        ));
    }

    #[test]
    fn macos_command_chords_include_editing_commands() {
        let events = chord_events(&Editing::Macos.select_all(), Editing::Macos);
        assert_eq!(events.len(), 4);
        assert_eq!(events[1].commands, vec!["selectAll"]);
        assert_eq!(events[1].kind, KeyEventKind::RawDown);
    }

    #[test]
    fn resolve_segments_prefers_laid_out_order_and_falls_back_when_incomplete() {
        let facts = SegmentFacts {
            kind: SegmentedKind::Date,
            value: String::new(),
            minimum: None,
            default: None,
            step: None,
            minutes: vec![Segment::Month, Segment::Day, Segment::Year],
            seconds: vec![Segment::Month, Segment::Day, Segment::Year],
        };
        let laid_out = vec!["day".to_owned(), "month".to_owned(), "year".to_owned()];
        assert_eq!(
            facts.resolve_segments(Some(&laid_out)),
            Ok(vec![Segment::Day, Segment::Month, Segment::Year])
        );
        assert_eq!(
            segment_keys(
                SegmentedKind::Date,
                "2026-11-02",
                &facts.resolve_segments(Some(&laid_out)).unwrap()
            ),
            Ok("02112026".to_owned())
        );
        let incomplete = vec!["day".to_owned(), "month".to_owned()];
        assert_eq!(
            facts.resolve_segments(Some(&incomplete)),
            Ok(vec![Segment::Month, Segment::Day, Segment::Year])
        );
    }
}
