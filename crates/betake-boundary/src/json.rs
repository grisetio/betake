use std::fmt::{self, Write as _};

use thiserror::Error;

const MAX_NESTING: usize = 990;
const MAX_INT_DIGITS: usize = 4300;
const SMALLEST_FIXED_EXPONENT: i32 = -4;
const LARGEST_FIXED_EXPONENT: i32 = 15;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Text(Vec<u8>);

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self(text.into_bytes())
    }
}

const fn is_surrogate(point: u32) -> bool {
    matches!(point, 0xd800..=0xdfff)
}

impl Text {
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    pub fn code_points(&self) -> CodePoints<'_> {
        CodePoints {
            bytes: &self.0,
            at: 0,
        }
    }

    pub fn push(&mut self, point: u32) {
        let mut push = |byte: u32| self.0.push(u8::try_from(byte & 0xff).unwrap_or(0));
        match point {
            0..=0x7f => push(point),
            0x80..=0x7ff => {
                push(0xc0 | (point >> 6));
                push(0x80 | (point & 0x3f));
            }
            0x800..=0xffff => {
                push(0xe0 | (point >> 12));
                push(0x80 | ((point >> 6) & 0x3f));
                push(0x80 | (point & 0x3f));
            }
            _ => {
                push(0xf0 | (point >> 18));
                push(0x80 | ((point >> 12) & 0x3f));
                push(0x80 | ((point >> 6) & 0x3f));
                push(0x80 | (point & 0x3f));
            }
        }
    }

    pub fn push_str(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
    }

    pub fn replace(&self, from: &str, to: &str) -> Self {
        Self(replace_bytes(&self.0, from.as_bytes(), to.as_bytes()))
    }

    pub fn contains(&self, part: &str) -> bool {
        find(&self.0, part.as_bytes(), 0).is_some()
    }

    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn lossy(&self) -> String {
        self.code_points()
            .map(|point| char::from_u32(point).unwrap_or('\u{fffd}'))
            .collect()
    }

    pub fn surrogateescape(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for point in self.code_points() {
            if is_surrogate(point) {
                out.push(
                    u8::try_from(point.checked_sub(0xdc00)?)
                        .ok()
                        .filter(|byte| *byte >= 0x80)?,
                );
            } else {
                let mut encoded = Self::default();
                encoded.push(point);
                out.extend(encoded.0);
            }
        }
        Some(out)
    }

    pub fn latin1(&self) -> Option<Vec<u8>> {
        self.code_points()
            .map(|point| u8::try_from(point).ok())
            .collect()
    }

    pub fn repr(&self) -> String {
        let points: Vec<u32> = self.code_points().collect();
        let single = u32::from('\'');
        let double = u32::from('"');
        let quote = if points.contains(&single) && !points.contains(&double) {
            double
        } else {
            single
        };
        let mut out = String::new();
        out.push(char::from_u32(quote).unwrap_or('\''));
        for point in points {
            match point {
                0x5c => out.push_str("\\\\"),
                0x0a => out.push_str("\\n"),
                0x0d => out.push_str("\\r"),
                0x09 => out.push_str("\\t"),
                _ if point == quote => {
                    out.push('\\');
                    out.push(char::from_u32(point).unwrap_or('\''));
                }
                _ if !printable(point) => {
                    let _ = if point < 0x100 {
                        write!(out, "\\x{point:02x}")
                    } else if point < 0x10000 {
                        write!(out, "\\u{point:04x}")
                    } else {
                        write!(out, "\\U{point:08x}")
                    };
                }
                _ => out.push(char::from_u32(point).unwrap_or('\u{fffd}')),
            }
        }
        out.push(char::from_u32(quote).unwrap_or('\''));
        out
    }
}

const fn printable(point: u32) -> bool {
    !matches!(
        point,
        0..=0x1f
            | 0x7f..=0xa0
            | 0xad
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x206f
            | 0x3000
            | 0xd800..=0xf8ff
            | 0xfeff
            | 0xfff0..=0xfffb
            | 0xe0000..
    )
}

pub struct CodePoints<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Iterator for CodePoints<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let first = u32::from(*self.bytes.get(self.at)?);
        let width = match first {
            0..=0x7f => 1,
            0x80..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => 4,
        };
        let continuation = |offset: usize| {
            self.bytes
                .get(self.at + offset)
                .map_or(0, |byte| u32::from(*byte) & 0x3f)
        };
        let point = match width {
            1 => first,
            2 => ((first & 0x1f) << 6) | continuation(1),
            3 => ((first & 0x0f) << 12) | (continuation(1) << 6) | continuation(2),
            _ => {
                ((first & 0x07) << 18)
                    | (continuation(1) << 12)
                    | (continuation(2) << 6)
                    | continuation(3)
            }
        };
        self.at += width;
        Some(point)
    }
}

pub fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return (from <= haystack.len()).then_some(from);
    }
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

pub fn replace_bytes(haystack: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() {
        let mut out = to.to_vec();
        for byte in haystack {
            out.push(*byte);
            out.extend_from_slice(to);
        }
        return out;
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut at = 0;
    while let Some(found) = find(haystack, from, at) {
        out.extend_from_slice(haystack.get(at..found).unwrap_or_default());
        out.extend_from_slice(to);
        at = found + from.len();
    }
    out.extend_from_slice(haystack.get(at..).unwrap_or_default());
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Integer {
    Small(i128),
    Big(String),
}

impl fmt::Display for Integer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Small(number) => write!(formatter, "{number}"),
            Self::Big(digits) => formatter.write_str(digits),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(Integer),
    Float(f64),
    Str(Text),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JsonError {
    #[error("{0}: line {1} column {2} (char {3})")]
    Syntax(&'static str, usize, usize, usize),
    #[error("Exceeds the limit (4300 digits) for integer string conversion")]
    DigitLimit,
    #[error("maximum recursion depth exceeded while decoding a JSON document")]
    TooDeep,
    #[error("duplicate keys {0}")]
    Duplicate(String),
    #[error("number {0} is not finite")]
    NotFinite(String),
    #[error("non-finite number {0}")]
    NonFiniteConstant(&'static str),
    #[error("Out of range float values are not JSON compliant")]
    NotCompliant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Compact,
    Spaced,
    Indent(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub ascii: bool,
    pub allow_nan: bool,
    pub layout: Layout,
}

impl Format {
    pub const COMPACT: Self = Self {
        ascii: true,
        allow_nan: true,
        layout: Layout::Compact,
    };
    pub const COMPACT_FINITE: Self = Self {
        ascii: true,
        allow_nan: false,
        layout: Layout::Compact,
    };
    pub const SPACED: Self = Self {
        ascii: true,
        allow_nan: true,
        layout: Layout::Spaced,
    };

    pub const fn indented(width: usize, ascii: bool) -> Self {
        Self {
            ascii,
            allow_nan: true,
            layout: Layout::Indent(width),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Number {
    Int(i128),
    Big,
    Float(f64),
}

impl Value {
    pub fn text(text: &str) -> Self {
        Self::Str(Text::from(text))
    }

    pub const fn int(number: i128) -> Self {
        Self::Int(Integer::Small(number))
    }

    pub fn object<K: Into<String>>(entries: impl IntoIterator<Item = (K, Self)>) -> Self {
        Self::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        self.entries()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub const fn entries(&self) -> Option<&Vec<(String, Self)>> {
        match self {
            Self::Object(entries) => Some(entries),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::Array(_) => None,
        }
    }

    pub const fn items(&self) -> Option<&Vec<Self>> {
        match self {
            Self::Array(items) => Some(items),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::Object(_) => None,
        }
    }

    pub const fn as_text(&self) -> Option<&Text> {
        match self {
            Self::Str(text) => Some(text),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        self.as_text()?.as_str()
    }

    pub const fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(Integer::Small(number)) => Some(*number),
            Self::Null
            | Self::Bool(_)
            | Self::Int(Integer::Big(_))
            | Self::Float(_)
            | Self::Str(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub const fn is_int(&self) -> bool {
        matches!(self, Self::Int(_))
    }

    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "str",
            Self::Array(_) => "list",
            Self::Object(_) => "dict",
        }
    }

    pub fn insert(entries: &mut Vec<(String, Self)>, key: &str, value: Self) {
        match entries.iter_mut().find(|(name, _)| name == key) {
            Some((_, slot)) => *slot = value,
            None => entries.push((key.to_owned(), value)),
        }
    }

    pub const fn hashable(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Object(_))
    }

    const fn number(&self) -> Option<Number> {
        match self {
            Self::Bool(flag) => Some(Number::Int(if *flag { 1 } else { 0 })),
            Self::Int(Integer::Small(number)) => Some(Number::Int(*number)),
            Self::Int(Integer::Big(_)) => Some(Number::Big),
            Self::Float(number) => Some(Number::Float(*number)),
            Self::Null | Self::Str(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    pub fn equals(&self, other: &Self) -> bool {
        if let (Some(left), Some(right)) = (self.number(), other.number()) {
            return match (left, right) {
                (Number::Int(left), Number::Int(right)) => left == right,
                (Number::Float(left), Number::Float(right)) => left == right,
                (Number::Int(integer), Number::Float(float))
                | (Number::Float(float), Number::Int(integer)) => {
                    float.is_finite()
                        && float.fract() == 0.0
                        && format!("{float:.0}") == integer.to_string()
                }
                (Number::Big, Number::Big) => self.big_digits() == other.big_digits(),
                (Number::Big, Number::Float(float)) | (Number::Float(float), Number::Big) => {
                    float.is_finite()
                        && float.fract() == 0.0
                        && Some(format!("{float:.0}").as_str())
                            == self.big_digits().or(other.big_digits())
                }
                (Number::Big, Number::Int(_)) | (Number::Int(_), Number::Big) => false,
            };
        }
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Str(left), Self::Str(right)) => left == right,
            (Self::Array(left), Self::Array(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right)
                        .all(|(item, other)| item.equals(other))
            }
            (Self::Object(left), Self::Object(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .all(|(key, value)| other.get(key).is_some_and(|found| value.equals(found)))
            }
            (
                Self::Null
                | Self::Bool(_)
                | Self::Int(_)
                | Self::Float(_)
                | Self::Str(_)
                | Self::Array(_)
                | Self::Object(_),
                _,
            ) => false,
        }
    }

    fn big_digits(&self) -> Option<&str> {
        match self {
            Self::Int(Integer::Big(digits)) => Some(digits),
            Self::Null
            | Self::Bool(_)
            | Self::Int(Integer::Small(_))
            | Self::Float(_)
            | Self::Str(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub fn repr(&self) -> String {
        match self {
            Self::Null => "None".to_owned(),
            Self::Bool(true) => "True".to_owned(),
            Self::Bool(false) => "False".to_owned(),
            Self::Int(number) => number.to_string(),
            Self::Float(number) => float_repr(*number),
            Self::Str(text) => text.repr(),
            Self::Array(items) => {
                let shown: Vec<String> = items.iter().map(Self::repr).collect();
                format!("[{}]", shown.join(", "))
            }
            Self::Object(entries) => {
                let shown: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| {
                        format!("{}: {}", Text::from(key.as_str()).repr(), value.repr())
                    })
                    .collect();
                format!("{{{}}}", shown.join(", "))
            }
        }
    }

    pub fn shown(&self) -> String {
        match self {
            Self::Str(text) => text.lossy(),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Array(_)
            | Self::Object(_) => self.repr(),
        }
    }

    pub fn dump(&self, format: Format) -> Result<String, JsonError> {
        let mut out = Text::default();
        self.write(&mut out, format, 0)?;
        Ok(out.lossy())
    }

    pub fn dump_text(&self, format: Format) -> Result<Text, JsonError> {
        let mut out = Text::default();
        self.write(&mut out, format, 0)?;
        Ok(out)
    }

    pub fn compact(&self) -> String {
        self.dump(Format::COMPACT).unwrap_or_default()
    }

    pub fn spaced(&self) -> String {
        self.dump(Format::SPACED).unwrap_or_default()
    }

    fn write(&self, out: &mut Text, format: Format, level: usize) -> Result<(), JsonError> {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(number) => out.push_str(&number.to_string()),
            Self::Float(number) if number.is_finite() => out.push_str(&float_repr(*number)),
            Self::Float(_) if !format.allow_nan => return Err(JsonError::NotCompliant),
            Self::Float(number) if number.is_nan() => out.push_str("NaN"),
            Self::Float(number) if *number > 0.0 => out.push_str("Infinity"),
            Self::Float(_) => out.push_str("-Infinity"),
            Self::Str(text) => write_string(out, text, format.ascii),
            Self::Array(items) if items.is_empty() => out.push_str("[]"),
            Self::Object(entries) if entries.is_empty() => out.push_str("{}"),
            Self::Array(items) => {
                out.push_str("[");
                for (index, item) in items.iter().enumerate() {
                    separate(out, format.layout, index, level + 1);
                    item.write(out, format, level + 1)?;
                }
                close(out, format.layout, level);
                out.push_str("]");
            }
            Self::Object(entries) => {
                out.push_str("{");
                for (index, (key, value)) in entries.iter().enumerate() {
                    separate(out, format.layout, index, level + 1);
                    write_string(out, &Text::from(key.as_str()), format.ascii);
                    out.push_str(if format.layout == Layout::Compact {
                        ":"
                    } else {
                        ": "
                    });
                    value.write(out, format, level + 1)?;
                }
                close(out, format.layout, level);
                out.push_str("}");
            }
        }
        Ok(())
    }
}

fn separate(out: &mut Text, layout: Layout, index: usize, level: usize) {
    match layout {
        Layout::Compact if index > 0 => out.push_str(","),
        Layout::Spaced if index > 0 => out.push_str(", "),
        Layout::Compact | Layout::Spaced => {}
        Layout::Indent(width) => {
            if index > 0 {
                out.push_str(",");
            }
            out.push_str("\n");
            out.push_str(&" ".repeat(width * level));
        }
    }
}

fn close(out: &mut Text, layout: Layout, level: usize) {
    if let Layout::Indent(width) = layout {
        out.push_str("\n");
        out.push_str(&" ".repeat(width * level));
    }
}

pub fn float_repr(number: f64) -> String {
    if number.is_nan() {
        return "nan".to_owned();
    }
    if number.is_infinite() {
        return if number > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    if number == 0.0 {
        return if number.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let mut out = String::new();
    if number.is_sign_negative() {
        out.push('-');
    }
    if (SMALLEST_FIXED_EXPONENT..=LARGEST_FIXED_EXPONENT).contains(&exponent) {
        let point = usize::try_from(exponent + 1).unwrap_or(0);
        if point == 0 {
            out.push_str("0.");
            let zeros = usize::try_from(-exponent - 1).unwrap_or(0);
            out.extend(std::iter::repeat_n('0', zeros));
            out.push_str(&digits);
        } else {
            let mut whole: Vec<char> = digits.chars().collect();
            let fraction: String = if whole.len() > point {
                whole.split_off(point).into_iter().collect()
            } else {
                whole.resize(point, '0');
                "0".to_owned()
            };
            out.extend(whole);
            out.push('.');
            out.push_str(&fraction);
        }
    } else {
        let mut characters = digits.chars();
        out.extend(characters.next());
        let rest: String = characters.collect();
        if !rest.is_empty() {
            out.push('.');
            out.push_str(&rest);
        }
        let sign = if exponent < 0 { '-' } else { '+' };
        let _ = write!(out, "e{sign}{:02}", exponent.unsigned_abs());
    }
    out
}

fn write_string(out: &mut Text, text: &Text, ascii: bool) {
    out.push_str("\"");
    for point in text.code_points() {
        match point {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(point),
            0..=0x1f => out.push_str(&format!("\\u{point:04x}")),
            _ if ascii && point > 0xffff => {
                let offset = point - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (offset >> 10),
                    0xdc00 + (offset & 0x3ff)
                ));
            }
            _ if ascii || is_surrogate(point) => out.push_str(&format!("\\u{point:04x}")),
            _ => out.push(point),
        }
    }
    out.push_str("\"");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Loads,
    Strict,
}

pub fn parse(text: &str) -> Result<Value, JsonError> {
    parse_with(text, Mode::Loads)
}

pub fn parse_bytes(bytes: &[u8]) -> Result<Value, JsonError> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| JsonError::Syntax("Invalid UTF-8", 1, 1, 0))?;
    parse(text)
}

pub fn parse_strict(text: &str) -> Result<Value, JsonError> {
    parse_with(text, Mode::Strict)
}

fn parse_with(text: &str, mode: Mode) -> Result<Value, JsonError> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
        mode,
    };
    if text.starts_with('\u{feff}') {
        return parser.fail("Unexpected UTF-8 BOM (decode using utf-8-sig)");
    }
    parser.skip_space();
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.at != parser.bytes.len() {
        return parser.fail("Extra data");
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    mode: Mode,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, literal: &str) -> bool {
        let found = self
            .bytes
            .get(self.at..)
            .is_some_and(|rest| rest.starts_with(literal.as_bytes()));
        if found {
            self.at += literal.len();
        }
        found
    }

    fn fail_at<T>(&self, what: &'static str, at: usize) -> Result<T, JsonError> {
        let before = self.bytes.get(..at).unwrap_or(self.bytes);
        let position = String::from_utf8_lossy(before).chars().count();
        let line = before.iter().filter(|byte| **byte == b'\n').count() + 1;
        let column = match before.iter().rposition(|byte| *byte == b'\n') {
            Some(newline) => {
                String::from_utf8_lossy(before.get(newline + 1..).unwrap_or_default())
                    .chars()
                    .count()
                    + 1
            }
            None => position + 1,
        };
        Err(JsonError::Syntax(what, line, column, position))
    }

    fn fail<T>(&self, what: &'static str) -> Result<T, JsonError> {
        self.fail_at(what, self.at)
    }

    fn constant(&self, value: f64, token: &'static str) -> Result<Value, JsonError> {
        match self.mode {
            Mode::Loads => Ok(Value::Float(value)),
            Mode::Strict => Err(JsonError::NonFiniteConstant(token)),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        match self.peek() {
            Some(b'"') => self.string().map(Value::Str),
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            _ if self.eat("null") => Ok(Value::Null),
            _ if self.eat("true") => Ok(Value::Bool(true)),
            _ if self.eat("false") => Ok(Value::Bool(false)),
            _ if self.eat("NaN") => self.constant(f64::NAN, "NaN"),
            _ if self.eat("Infinity") => self.constant(f64::INFINITY, "Infinity"),
            _ if self.eat("-Infinity") => self.constant(f64::NEG_INFINITY, "-Infinity"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.fail("Expecting value"),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > MAX_NESTING {
            return Err(JsonError::TooDeep);
        }
        self.at += 1;
        let mut entries: Vec<(String, Value)> = Vec::new();
        let mut duplicates: Vec<String> = Vec::new();
        self.skip_space();
        if !self.eat("}") {
            loop {
                if self.peek() != Some(b'"') {
                    return self.fail("Expecting property name enclosed in double quotes");
                }
                let start = self.at;
                let key = self.string()?;
                let Some(key) = key.as_str().map(str::to_owned) else {
                    return self.fail_at("Unsupported lone surrogate in a key", start);
                };
                self.skip_space();
                if !self.eat(":") {
                    return self.fail("Expecting ':' delimiter");
                }
                self.skip_space();
                let value = self.value(depth)?;
                if entries.iter().any(|(name, _)| *name == key) && !duplicates.contains(&key) {
                    duplicates.push(key.clone());
                }
                Value::insert(&mut entries, &key, value);
                self.skip_space();
                if self.eat("}") {
                    break;
                }
                if !self.eat(",") {
                    return self.fail("Expecting ',' delimiter");
                }
                self.skip_space();
            }
        }
        if self.mode == Mode::Strict && !duplicates.is_empty() {
            duplicates.sort();
            let shown: Vec<String> = duplicates
                .iter()
                .map(|key| Text::from(key.as_str()).repr())
                .collect();
            return Err(JsonError::Duplicate(format!("[{}]", shown.join(", "))));
        }
        Ok(Value::Object(entries))
    }

    fn array(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > MAX_NESTING {
            return Err(JsonError::TooDeep);
        }
        self.at += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.eat("]") {
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.skip_space();
            if self.eat("]") {
                return Ok(Value::Array(items));
            }
            if !self.eat(",") {
                return self.fail("Expecting ',' delimiter");
            }
            self.skip_space();
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Value, JsonError> {
        let start = self.at;
        self.eat("-");
        match self.peek() {
            Some(b'1'..=b'9') => {
                self.digits();
            }
            Some(b'0') => self.at += 1,
            _ => return self.fail_at("Expecting value", start),
        }
        let mut integral = true;
        if self.peek() == Some(b'.') && matches!(self.bytes.get(self.at + 1), Some(b'0'..=b'9')) {
            self.at += 1;
            self.digits();
            integral = false;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exponent = self.at;
            self.at += 1;
            if matches!(self.peek(), Some(b'-' | b'+')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                self.at = exponent;
            } else {
                integral = false;
            }
        }
        let text =
            std::str::from_utf8(self.bytes.get(start..self.at).unwrap_or_default()).unwrap_or("0");
        if integral {
            return integer(text);
        }
        let number: f64 = text.parse().unwrap_or(f64::NAN);
        if self.mode == Mode::Strict && !number.is_finite() {
            return Err(JsonError::NotFinite(text.to_owned()));
        }
        Ok(Value::Float(number))
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
        let unit = u32::from_str_radix(digits, 16).ok()?;
        self.at += 4;
        Some(unit)
    }

    fn string(&mut self) -> Result<Text, JsonError> {
        let begin = self.at;
        self.at += 1;
        let mut out = Text::default();
        loop {
            let start = self.at;
            while let Some(byte) = self.peek() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                self.at += 1;
            }
            out.0
                .extend_from_slice(self.bytes.get(start..self.at).unwrap_or_default());
            match self.peek() {
                None => return self.fail_at("Unterminated string starting at", begin),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    self.escape(&mut out, begin)?;
                }
                Some(_) => return self.fail("Invalid control character at"),
            }
        }
    }

    fn escape(&mut self, out: &mut Text, begin: usize) -> Result<(), JsonError> {
        let Some(byte) = self.peek() else {
            return self.fail_at("Unterminated string starting at", begin);
        };
        let point = match byte {
            b'"' => 0x22,
            b'\\' => 0x5c,
            b'/' => 0x2f,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => 0x0a,
            b'r' => 0x0d,
            b't' => 0x09,
            b'u' => {
                self.at += 1;
                return self.unicode(out);
            }
            _ => return self.fail_at("Invalid \\escape", self.at - 1),
        };
        self.at += 1;
        out.push(point);
        Ok(())
    }

    fn unicode(&mut self, out: &mut Text) -> Result<(), JsonError> {
        let Some(unit) = self.hex4() else {
            return self.fail_at("Invalid \\uXXXX escape", self.at - 1);
        };
        if (0xd800..0xdc00).contains(&unit) && self.bytes.get(self.at..self.at + 2) == Some(b"\\u")
        {
            let back = self.at;
            self.at += 2;
            let Some(low) = self.hex4() else {
                return self.fail_at("Invalid \\uXXXX escape", self.at - 1);
            };
            if (0xdc00..0xe000).contains(&low) {
                out.push(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00));
                return Ok(());
            }
            self.at = back;
        }
        out.push(unit);
        Ok(())
    }
}

fn integer(text: &str) -> Result<Value, JsonError> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    if digits.len() > MAX_INT_DIGITS {
        return Err(JsonError::DigitLimit);
    }
    if let Ok(number) = text.parse::<i128>() {
        return Ok(Value::int(number));
    }
    let shown = if negative {
        format!("-{digits}")
    } else {
        digits.to_owned()
    };
    Ok(Value::Int(Integer::Big(shown)))
}

pub fn backslash_decode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        for byte in chunk.invalid() {
            let _ = write!(out, "\\x{byte:02x}");
        }
    }
    out
}

pub fn bytes_repr(bytes: &[u8]) -> String {
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    let mut out = String::from("b");
    out.push(char::from(quote));
    for byte in bytes {
        match *byte {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ if *byte == quote => {
                out.push('\\');
                out.push(char::from(quote));
            }
            0x20..=0x7e => out.push(char::from(*byte)),
            _ => {
                let _ = write!(out, "\\x{byte:02x}");
            }
        }
    }
    out.push(char::from(quote));
    out
}

pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut characters = text.char_indices().peekable();
    while let Some((at, character)) = characters.next() {
        let end = match character {
            '\r' => match characters.peek() {
                Some((next, '\n')) => {
                    let next = *next;
                    characters.next();
                    next + 1
                }
                _ => at + 1,
            },
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => at + character.len_utf8(),
            _ => continue,
        };
        lines.extend(text.get(start..end));
        start = end;
    }
    if start < text.len() {
        lines.extend(text.get(start..));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{
        Format, Text, Value, backslash_decode, float_repr, parse, parse_strict, splitlines,
    };

    #[test]
    fn floats_print_as_python_repr_prints_them() {
        for (number, shown) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.1, "0.1"),
            (0.00001, "1e-05"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (5e-324, "5e-324"),
            (123_456.789, "123456.789"),
        ] {
            assert_eq!(float_repr(number), shown, "{number}");
        }
    }

    #[test]
    fn lone_surrogates_survive_a_round_trip() {
        let value = parse(r#"{"title":"A\ud800B","pair":"\ud83d\ude00","low":"\udcff"}"#).unwrap();
        assert_eq!(
            value.compact(),
            r#"{"title":"A\ud800B","pair":"\ud83d\ude00","low":"\udcff"}"#
        );
        assert_eq!(
            value.dump(Format::indented(2, false)).unwrap(),
            "{\n  \"title\": \"A\\ud800B\",\n  \"pair\": \"\u{1f600}\",\n  \"low\": \"\\udcff\"\n}"
        );
        assert_eq!(
            value
                .get("low")
                .and_then(Value::as_text)
                .and_then(Text::surrogateescape),
            Some(vec![0xff])
        );
        assert_eq!(
            value
                .get("title")
                .and_then(Value::as_text)
                .and_then(Text::surrogateescape),
            None
        );
    }

    #[test]
    fn loads_accepts_and_refuses_what_python_does() {
        assert_eq!(
            parse("[NaN, 1e400, -0, 1E2]").unwrap().compact(),
            "[NaN,Infinity,0,100.0]"
        );
        assert_eq!(
            parse(r#"{"a": 1, "b": 2, "a": 3}"#).unwrap().compact(),
            r#"{"a":3,"b":2}"#
        );
        for text in [
            "",
            "01",
            "[1,]",
            "{\"a\":1,}",
            "\"\u{1}\"",
            "\"\\x\"",
            "[1] 2",
            "1.",
            "-",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        assert!(parse(&"9".repeat(4301)).is_err());
        assert!(parse(&"9".repeat(4300)).is_ok());
        assert!(parse_strict(r#"{"a":1,"a":2}"#).is_err());
        assert!(parse_strict("[1e400]").is_err());
        assert!(parse_strict("[NaN]").is_err());
        assert_eq!(
            parse("123456789012345678901234567890123456789012")
                .unwrap()
                .compact(),
            "123456789012345678901234567890123456789012"
        );
    }

    #[test]
    fn indented_dumps_match_python() {
        let value = parse(r#"{"a": [], "b": {}, "c": [1, {"d": "é"}]}"#).unwrap();
        assert_eq!(
            value.dump(Format::indented(1, true)).unwrap(),
            "{\n \"a\": [],\n \"b\": {},\n \"c\": [\n  1,\n  {\n   \"d\": \"\\u00e9\"\n  }\n ]\n}"
        );
    }

    #[test]
    fn text_helpers_match_python() {
        assert_eq!(
            backslash_decode(b"caf\xe9 \xed\xa0\x80!"),
            "caf\\xe9 \\xed\\xa0\\x80!"
        );
        assert_eq!(
            splitlines("a\nb\r\nc\rd\u{2028}e"),
            ["a\n", "b\r\n", "c\r", "d\u{2028}", "e"]
        );
        assert_eq!(Text::from("it's").repr(), "\"it's\"");
        assert_eq!(Text::from("a\u{7f}").repr(), "'a\\x7f'");
    }
}
