use std::fmt;

use betake_protocol::{FiniteF64, JsonString, Object, Value};

use super::adapter::{FocusedField, HistoryDirection, PanPhase, Point, PointerButton, Rect};
use super::loads::{Json, LoadError, Number, loads};
use super::window::ViewerArea;

pub const POINTER_COORDINATE_LIMIT: f64 = 100_000.0;
pub const MAX_TEXT_CHARS: usize = 2_048;
pub const MAX_PASTE_CHARS: usize = 32_768;
pub const MAX_FILL_CHARS: usize = 1_024;
pub const MAX_CLICKS: i64 = 3;
pub const MAX_KEY_STROKES: i64 = 256;
pub const MAX_PATH_POINTS: usize = 128;
pub const TIMESTAMP_LIMIT_MS: f64 = 1e12;
pub const NAMED_KEYS: [&str; 31] = [
    "Alt",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "Backspace",
    "CapsLock",
    "Control",
    "Delete",
    "End",
    "Enter",
    "Escape",
    "F1",
    "F10",
    "F11",
    "F12",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "Home",
    "Insert",
    "Meta",
    "PageDown",
    "PageUp",
    "Shift",
    "Tab",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Points,
    X,
    Y,
    T,
    Dx,
    Dy,
    Phase,
    Button,
    Clicks,
    Key,
    Count,
    Direction,
    Text,
    Chord,
    Username,
    Password,
    Code,
    Width,
    Height,
}

impl Field {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Points => "points",
            Self::X => "x",
            Self::Y => "y",
            Self::T => "t",
            Self::Dx => "dx",
            Self::Dy => "dy",
            Self::Phase => "phase",
            Self::Button => "button",
            Self::Clicks => "clicks",
            Self::Key => "key",
            Self::Count => "count",
            Self::Direction => "direction",
            Self::Text => "text",
            Self::Chord => "chord",
            Self::Username => "username",
            Self::Password => "password",
            Self::Code => "code",
            Self::Width => "width",
            Self::Height => "height",
        }
    }
}

impl fmt::Display for Field {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the message is not JSON")]
    NotJson,
    #[error("the message nests deeper than Python's JSON reader allows")]
    TooDeep,
    #[error("the message is not a JSON object")]
    NotAnObject,
    #[error("the message type is a list or an object")]
    UnhashableType,
    #[error("the message type is not one the viewer sends")]
    UnknownType,
    #[error("the message's {0} is missing or out of bounds")]
    Invalid(Field),
    #[error("the fill carries no username, password or code")]
    EmptyFill,
    #[error("the message's {0} is an integer too large for a float")]
    Overflow(Field),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMiss {
    TooLong,
    Characters,
    NotTaken,
}

impl PasteMiss {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLong => "too_long",
            Self::Characters => "characters",
            Self::NotTaken => "not_taken",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position(Point);

impl Position {
    fn new(x: Option<f64>, y: Option<f64>) -> Result<Self, Refusal> {
        let x = x.filter(|x| *x >= 0.0).ok_or(Refusal::Invalid(Field::X))?;
        let y = y.filter(|y| *y >= 0.0).ok_or(Refusal::Invalid(Field::Y))?;
        Ok(Self(Point { x, y }))
    }

    pub fn point(self) -> Point {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delta(Point);

impl Delta {
    pub fn new(x: f64, y: f64) -> Option<Self> {
        let within = |value: f64| value.abs() <= POINTER_COORDINATE_LIMIT;
        (within(x) && within(y)).then_some(Self(Point { x, y }))
    }

    pub fn point(self) -> Point {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample {
    pub position: Position,
    pub at_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path(Vec<PathSample>);

impl Path {
    pub fn samples(&self) -> &[PathSample] {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clicks(i64);

impl Clicks {
    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strokes(i64);

impl Strokes {
    pub fn get(self) -> i64 {
        self.0
    }
}

macro_rules! hidden_text {
    ($name:ident($text:ty), $view:ident -> $viewed:ty) => {
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name($text);

        impl $name {
            pub fn $view(&self) -> &$viewed {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .debug_struct(stringify!($name))
                    .finish_non_exhaustive()
            }
        }
    };
}

hidden_text!(Key(String), as_str -> str);
hidden_text!(EnteredText(JsonString), as_json -> JsonString);
hidden_text!(PasteText(String), as_str -> str);
hidden_text!(FillValue(JsonString), as_json -> JsonString);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fill {
    username: Option<FillValue>,
    password: Option<FillValue>,
    code: Option<FillValue>,
}

impl Fill {
    pub fn username(&self) -> Option<&FillValue> {
        self.username.as_ref()
    }

    pub fn password(&self) -> Option<&FillValue> {
        self.password.as_ref()
    }

    pub fn code(&self) -> Option<&FillValue> {
        self.code.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewerInput {
    Move(Position),
    Moves(Path),
    Aim(Position),
    Press {
        position: Position,
        button: PointerButton,
        pressed: bool,
        clicks: Clicks,
    },
    Tap {
        position: Position,
        button: PointerButton,
        clicks: Clicks,
    },
    Wheel {
        position: Position,
        delta: Delta,
    },
    Pan {
        position: Position,
        phase: PanPhase,
        delta: Delta,
    },
    Key {
        key: Key,
        pressed: bool,
    },
    Strokes {
        key: Key,
        count: Strokes,
    },
    Text(EnteredText),
    Paste {
        text: PasteText,
        chord: bool,
    },
    PasteMissed(PasteMiss),
    Fill(Fill),
    History(HistoryDirection),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewerMessage {
    Ping,
    Area(ViewerArea),
    Input(ViewerInput),
}

impl ViewerMessage {
    pub fn parse(payload: &str) -> Result<Self, Refusal> {
        let message = object(payload)?;
        if message.has_only_key("type")
            && message.get("type").is_some_and(|kind| kind.is_str("ping"))
        {
            return Ok(Self::Ping);
        }
        match ViewerArea::from_message(&message) {
            Ok(area) => return Ok(Self::Area(area)),
            Err(overflow @ Refusal::Overflow(_)) => return Err(overflow),
            Err(
                Refusal::NotJson
                | Refusal::TooDeep
                | Refusal::NotAnObject
                | Refusal::UnhashableType
                | Refusal::UnknownType
                | Refusal::Invalid(_)
                | Refusal::EmptyFill,
            ) => {}
        }
        ViewerInput::from_message(&message).map(Self::Input)
    }
}

pub(crate) fn object(payload: &str) -> Result<Json, Refusal> {
    let message = loads(payload).map_err(|error| match error {
        LoadError::Malformed => Refusal::NotJson,
        LoadError::TooDeep => Refusal::TooDeep,
    })?;
    if message.is_object() {
        Ok(message)
    } else {
        Err(Refusal::NotAnObject)
    }
}

pub(crate) fn finite(message: &Json, field: Field, limit: f64) -> Result<Option<f64>, Refusal> {
    match message
        .get(field.as_str())
        .map_or(Number::Absent, Json::number)
    {
        Number::Absent => Ok(None),
        Number::Overflow => Err(Refusal::Overflow(field)),
        Number::Float(value) => Ok((value.is_finite() && value.abs() <= limit).then_some(value)),
    }
}

impl ViewerInput {
    pub fn parse(payload: &str) -> Result<Self, Refusal> {
        Self::from_message(&object(payload)?)
    }

    fn from_message(message: &Json) -> Result<Self, Refusal> {
        let kind = message.get("type").unwrap_or(&Json::Null);
        if kind.is_str("text") {
            return entered_text(message.get("text")).map(Self::Text);
        }
        if kind.is_str("paste") {
            return pasted(message);
        }
        if kind.is_str("fill") {
            return filled(message).map(Self::Fill);
        }
        if kind.is_str("moves") {
            return path(message.get("points")).map(Self::Moves);
        }
        if !kind.is_hashable() {
            return Err(Refusal::UnhashableType);
        }
        if kind.is_str("keydown") || kind.is_str("keyup") {
            let key = forwardable_key(message.get("key")).ok_or(Refusal::Invalid(Field::Key))?;
            return Ok(Self::Key {
                key,
                pressed: kind.is_str("keydown"),
            });
        }
        if kind.is_str("key") {
            let key = forwardable_key(message.get("key")).ok_or(Refusal::Invalid(Field::Key))?;
            let count = count(message.get("count"), MAX_KEY_STROKES)
                .map(Strokes)
                .ok_or(Refusal::Invalid(Field::Count))?;
            return Ok(Self::Strokes { key, count });
        }
        if kind.is_str("history") {
            return named(
                message.get("direction"),
                &HistoryDirection::ALL,
                |direction| direction.as_str(),
            )
            .map(Self::History)
            .ok_or(Refusal::Invalid(Field::Direction));
        }
        let x = finite(message, Field::X, POINTER_COORDINATE_LIMIT)?;
        let y = finite(message, Field::Y, POINTER_COORDINATE_LIMIT)?;
        let position = Position::new(x, y);
        if kind.is_str("move") {
            return position.map(Self::Move);
        }
        if kind.is_str("aim") {
            return position.map(Self::Aim);
        }
        if kind.is_str("wheel") {
            let position = position?;
            let delta = delta(message)?;
            return Ok(Self::Wheel {
                position,
                delta: delta?,
            });
        }
        if kind.is_str("pan") {
            let position = position?;
            let delta = delta(message)?;
            let phase = named(message.get("phase"), &PanPhase::ALL, |phase| phase.as_str())
                .ok_or(Refusal::Invalid(Field::Phase))?;
            return Ok(Self::Pan {
                position,
                phase,
                delta: delta?,
            });
        }
        let pressed = kind.is_str("down");
        if pressed || kind.is_str("up") || kind.is_str("tap") {
            let position = position?;
            let button = match message.get("button") {
                None => PointerButton::Left,
                Some(button) => named(Some(button), &PointerButton::ALL, |button| button.as_str())
                    .ok_or(Refusal::Invalid(Field::Button))?,
            };
            let clicks = count(message.get("clicks"), MAX_CLICKS)
                .map(Clicks)
                .ok_or(Refusal::Invalid(Field::Clicks))?;
            if kind.is_str("tap") {
                return Ok(Self::Tap {
                    position,
                    button,
                    clicks,
                });
            }
            return Ok(Self::Press {
                position,
                button,
                pressed,
                clicks,
            });
        }
        position?;
        Err(Refusal::UnknownType)
    }
}

fn code_points(units: &[u16]) -> impl Iterator<Item = u32> + '_ {
    char::decode_utf16(units.iter().copied()).map(|decoded| match decoded {
        Ok(character) => u32::from(character),
        Err(lone) => u32::from(lone.unpaired_surrogate()),
    })
}

fn bounded_text(
    value: Option<&Json>,
    limit: usize,
    refused: impl Fn(u32) -> bool,
) -> Option<JsonString> {
    let Some(Json::String(units)) = value else {
        return None;
    };
    let length = code_points(units).count();
    if !(1..=limit).contains(&length) || code_points(units).any(refused) {
        return None;
    }
    Some(JsonString::from_units(units.clone()))
}

fn entered_text(value: Option<&Json>) -> Result<EnteredText, Refusal> {
    bounded_text(value, MAX_TEXT_CHARS, |code| code < 0x20 || code == 0x7f)
        .map(EnteredText)
        .ok_or(Refusal::Invalid(Field::Text))
}

fn unpastable(code: u32) -> bool {
    (code < 0x20 && !matches!(code, 0x09 | 0x0a | 0x0d))
        || code == 0x7f
        || (0xd800..=0xdfff).contains(&code)
}

fn pasted(message: &Json) -> Result<ViewerInput, Refusal> {
    let Some(Json::String(units)) = message.get("text").filter(|text| !text.is_str("")) else {
        return Err(Refusal::Invalid(Field::Text));
    };
    let chord = match message.get("chord") {
        None => false,
        Some(Json::Bool(chord)) => *chord,
        Some(
            Json::Null
            | Json::Integer(_)
            | Json::Float(_)
            | Json::String(_)
            | Json::Array(_)
            | Json::Object(_),
        ) => return Err(Refusal::Invalid(Field::Chord)),
    };
    if code_points(units).count() > MAX_PASTE_CHARS {
        return Ok(ViewerInput::PasteMissed(PasteMiss::TooLong));
    }
    if code_points(units).any(unpastable) {
        return Ok(ViewerInput::PasteMissed(PasteMiss::Characters));
    }
    Ok(ViewerInput::Paste {
        text: PasteText(String::from_utf16_lossy(units)),
        chord,
    })
}

fn filled(message: &Json) -> Result<Fill, Refusal> {
    let value = |field: Field| -> Result<Option<FillValue>, Refusal> {
        message
            .get(field.as_str())
            .map(|value| {
                bounded_text(Some(value), MAX_FILL_CHARS, |code| {
                    code < 0x20 || (0x7f..=0x9f).contains(&code)
                })
                .map(FillValue)
                .ok_or(Refusal::Invalid(field))
            })
            .transpose()
    };
    let fill = Fill {
        username: value(Field::Username)?,
        password: value(Field::Password)?,
        code: value(Field::Code)?,
    };
    if fill.username.is_none() && fill.password.is_none() && fill.code.is_none() {
        return Err(Refusal::EmptyFill);
    }
    Ok(fill)
}

fn path(points: Option<&Json>) -> Result<Path, Refusal> {
    let Some(Json::Array(entries)) = points else {
        return Err(Refusal::Invalid(Field::Points));
    };
    if !(1..=MAX_PATH_POINTS).contains(&entries.len()) {
        return Err(Refusal::Invalid(Field::Points));
    }
    let mut samples = Vec::with_capacity(entries.len());
    for entry in entries {
        if !entry.is_object() {
            return Err(Refusal::Invalid(Field::Points));
        }
        let x = finite(entry, Field::X, POINTER_COORDINATE_LIMIT)?;
        let y = finite(entry, Field::Y, POINTER_COORDINATE_LIMIT)?;
        let at_ms = finite(entry, Field::T, TIMESTAMP_LIMIT_MS)?;
        let position = Position::new(x, y)?;
        let at_ms = at_ms.ok_or(Refusal::Invalid(Field::T))?;
        samples.push(PathSample { position, at_ms });
    }
    Ok(Path(samples))
}

fn delta(message: &Json) -> Result<Result<Delta, Refusal>, Refusal> {
    let dx = finite(message, Field::Dx, POINTER_COORDINATE_LIMIT)?;
    let dy = finite(message, Field::Dy, POINTER_COORDINATE_LIMIT)?;
    Ok(match (dx, dy) {
        (Some(dx), Some(dy)) => Delta::new(dx, dy).ok_or(Refusal::Invalid(Field::Dx)),
        (None, _) => Err(Refusal::Invalid(Field::Dx)),
        (Some(_), None) => Err(Refusal::Invalid(Field::Dy)),
    })
}

fn forwardable_key(value: Option<&Json>) -> Option<Key> {
    let Some(Json::String(units)) = value else {
        return None;
    };
    let key = String::from_utf16(units).ok()?;
    let mut characters = key.chars();
    let printable = matches!(
        (characters.next(), characters.next()),
        (Some(' '..='~'), None)
    );
    (printable || NAMED_KEYS.contains(&key.as_str())).then_some(Key(key))
}

fn count(value: Option<&Json>, limit: i64) -> Option<i64> {
    match value {
        None => Some(1),
        Some(value) => value.integer().filter(|count| (1..=limit).contains(count)),
    }
}

fn named<T: Copy>(value: Option<&Json>, all: &[T], name: impl Fn(T) -> &'static str) -> Option<T> {
    let value = value?;
    all.iter().copied().find(|each| value.is_str(name(*each)))
}

fn number(value: f64) -> Value {
    FiniteF64::new(value).map_or(Value::Null, Value::Float)
}

fn rect(rect: Option<Rect>) -> Value {
    let Some(rect) = rect else {
        return Value::Null;
    };
    let mut object = Object::new();
    object.insert("x", number(rect.x));
    object.insert("y", number(rect.y));
    object.insert("width", number(rect.width));
    object.insert("height", number(rect.height));
    Value::Object(object)
}

pub fn field_message(field: &FocusedField) -> Object {
    let mut message = Object::new();
    message.insert("type", Value::String(JsonString::from("field")));
    message.insert("editable", Value::Bool(field.editable));
    message.insert("password", Value::Bool(field.password));
    message.insert("rect", rect(field.rect));
    message.insert("caret", rect(field.caret));
    message.insert(
        "login",
        Value::String(JsonString::from(field.login.as_str())),
    );
    message.insert("paired", Value::Bool(field.paired));
    message
}

pub fn paste_miss_message(miss: PasteMiss) -> Object {
    let mut message = Object::new();
    message.insert("type", Value::String(JsonString::from("paste_missed")));
    message.insert("reason", Value::String(JsonString::from(miss.as_str())));
    message
}
