use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write as _;

pub const INTEGER_DIGIT_LIMIT: usize = 4300;
pub const MAX_NESTING: usize = 9_997;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PyStr(Vec<u16>);

impl PyStr {
    pub fn from_units(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn to_utf8(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    pub fn is(&self, text: &str) -> bool {
        self.0.iter().copied().eq(text.encode_utf16())
    }
}

impl From<&str> for PyStr {
    fn from(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(String),
    Float(f64),
    Str(PyStr),
    List(Vec<JsonValue>),
    Object(Vec<(PyStr, JsonValue)>),
}

impl JsonValue {
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(pairs) => pairs
                .iter()
                .find_map(|(name, value)| name.is(key).then_some(value)),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::List(_) => None,
        }
    }

    pub fn equals_one(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::Int(digits) => digits == "1",
            Self::Float(value) => *value == 1.0,
            Self::Null | Self::Str(_) | Self::List(_) | Self::Object(_) => false,
        }
    }

    pub fn is_hashable(&self) -> bool {
        match self {
            Self::List(_) | Self::Object(_) => false,
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Float(_) | Self::Str(_) => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JsonError {
    #[error("the document is not JSON")]
    Malformed,
    #[error("the document is not in a Unicode encoding")]
    Undecodable,
    #[error("Exceeds the limit ({INTEGER_DIGIT_LIMIT} digits) for integer string conversion")]
    IntegerTooLong,
    #[error("maximum recursion depth exceeded while decoding a JSON document")]
    TooDeep,
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16,
    Utf16Be,
    Utf16Le,
    Utf32,
    Utf32Be,
    Utf32Le,
}

fn detect_encoding(bytes: &[u8]) -> Encoding {
    if bytes.starts_with(&[0, 0, 0xfe, 0xff]) || bytes.starts_with(&[0xff, 0xfe, 0, 0]) {
        return Encoding::Utf32;
    }
    if bytes.starts_with(&[0xfe, 0xff]) || bytes.starts_with(&[0xff, 0xfe]) {
        return Encoding::Utf16;
    }
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return Encoding::Utf8Bom;
    }
    match bytes {
        [0, second, _, _, ..] => {
            if *second == 0 {
                Encoding::Utf32Be
            } else {
                Encoding::Utf16Be
            }
        }
        [_, 0, third, fourth, ..] => {
            if *third != 0 || *fourth != 0 {
                Encoding::Utf16Le
            } else {
                Encoding::Utf32Le
            }
        }
        [0, _] => Encoding::Utf16Be,
        [_, 0] => Encoding::Utf16Le,
        _ => Encoding::Utf8,
    }
}

fn push_point(units: &mut Vec<u16>, point: u32) -> Option<()> {
    if (0xd800..=0xdfff).contains(&point) {
        units.push(u16::try_from(point).ok()?);
        return Some(());
    }
    let character = char::from_u32(point)?;
    let mut buffer = [0; 2];
    units.extend_from_slice(character.encode_utf16(&mut buffer));
    Some(())
}

fn decode_utf8_surrogatepass(bytes: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&lead) = bytes.get(index) {
        let (length, initial) = match lead {
            0x00..=0x7f => (1, u32::from(lead)),
            0xc2..=0xdf => (2, u32::from(lead & 0x1f)),
            0xe0..=0xef => (3, u32::from(lead & 0x0f)),
            0xf0..=0xf4 => (4, u32::from(lead & 0x07)),
            _ => return None,
        };
        let mut point = initial;
        for offset in 1..length {
            let byte = *bytes.get(index + offset)?;
            if byte & 0xc0 != 0x80 {
                return None;
            }
            point = (point << 6) | u32::from(byte & 0x3f);
        }
        let shortest = match length {
            2 => point >= 0x80,
            3 => point >= 0x800,
            4 => (0x1_0000..=0x10_ffff).contains(&point),
            _ => true,
        };
        if !shortest {
            return None;
        }
        push_point(&mut units, point)?;
        index += length;
    }
    Some(units)
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> Option<Vec<u16>> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    Some(
        bytes
            .chunks_exact(2)
            .map(|pair| {
                let array = [
                    pair.first().copied().unwrap_or(0),
                    pair.get(1).copied().unwrap_or(0),
                ];
                if big_endian {
                    u16::from_be_bytes(array)
                } else {
                    u16::from_le_bytes(array)
                }
            })
            .collect(),
    )
}

fn decode_utf32(bytes: &[u8], big_endian: bool) -> Option<Vec<u16>> {
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for quad in bytes.chunks_exact(4) {
        let array = <[u8; 4]>::try_from(quad).ok()?;
        let point = if big_endian {
            u32::from_be_bytes(array)
        } else {
            u32::from_le_bytes(array)
        };
        push_point(&mut units, point)?;
    }
    Some(units)
}

fn decode(bytes: &[u8]) -> Option<Vec<u16>> {
    match detect_encoding(bytes) {
        Encoding::Utf8 => decode_utf8_surrogatepass(bytes),
        Encoding::Utf8Bom => decode_utf8_surrogatepass(bytes.get(3..)?),
        Encoding::Utf16 => {
            let big_endian = bytes.starts_with(&[0xfe, 0xff]);
            decode_utf16(bytes.get(2..)?, big_endian)
        }
        Encoding::Utf16Be => decode_utf16(bytes, true),
        Encoding::Utf16Le => decode_utf16(bytes, false),
        Encoding::Utf32 => {
            let big_endian = bytes.starts_with(&[0, 0, 0xfe, 0xff]);
            decode_utf32(bytes.get(4..)?, big_endian)
        }
        Encoding::Utf32Be => decode_utf32(bytes, true),
        Encoding::Utf32Le => decode_utf32(bytes, false),
    }
}

pub fn loads_bytes(bytes: &[u8]) -> Result<JsonValue, JsonError> {
    let units = decode(bytes).ok_or(JsonError::Undecodable)?;
    Parser::new(&units).document()
}

pub fn loads_utf8(bytes: &[u8]) -> Result<JsonValue, JsonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| JsonError::Undecodable)?;
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.first() == Some(&0xfeff) {
        return Err(JsonError::Malformed);
    }
    Parser::new(&units).document()
}

#[derive(Default)]
struct OpenObject {
    pairs: Vec<(PyStr, JsonValue)>,
    positions: HashMap<PyStr, usize>,
}

impl OpenObject {
    fn insert(&mut self, key: PyStr, value: JsonValue) {
        match self.positions.entry(key) {
            Entry::Occupied(position) => {
                if let Some((_, existing)) = self.pairs.get_mut(*position.get()) {
                    *existing = value;
                }
            }
            Entry::Vacant(position) => {
                self.pairs.push((position.key().clone(), value));
                position.insert(self.pairs.len() - 1);
            }
        }
    }
}

enum Frame {
    List(Vec<JsonValue>),
    Object(OpenObject, PyStr),
}

struct Parser<'a> {
    units: &'a [u16],
    position: usize,
}

fn is_digit(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

fn hex_value(unit: u16) -> Option<u16> {
    char::from_u32(u32::from(unit))?
        .to_digit(16)
        .and_then(|value| u16::try_from(value).ok())
}

impl<'a> Parser<'a> {
    fn new(units: &'a [u16]) -> Self {
        Self { units, position: 0 }
    }

    fn peek(&self) -> Option<u16> {
        self.units.get(self.position).copied()
    }

    fn at(&self, offset: usize) -> Option<u16> {
        self.units.get(self.position + offset).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.position += 1;
        }
    }

    fn eat(&mut self, unit: u8) -> bool {
        if self.peek() == Some(u16::from(unit)) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn literal(&mut self, word: &str) -> bool {
        let matched = word
            .encode_utf16()
            .enumerate()
            .all(|(offset, unit)| self.at(offset) == Some(unit));
        if matched {
            self.position += word.len();
        }
        matched
    }

    fn document(mut self) -> Result<JsonValue, JsonError> {
        self.skip_whitespace();
        let value = self.value()?;
        self.skip_whitespace();
        if self.position == self.units.len() {
            Ok(value)
        } else {
            Err(JsonError::Malformed)
        }
    }

    fn value(&mut self) -> Result<JsonValue, JsonError> {
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            let Some(mut finished) = self.scalar_or_open(&mut stack)? else {
                continue;
            };
            loop {
                let Some(frame) = stack.pop() else {
                    return Ok(finished);
                };
                self.skip_whitespace();
                match frame {
                    Frame::List(mut items) => {
                        items.push(finished);
                        if self.eat(b',') {
                            self.skip_whitespace();
                            stack.push(Frame::List(items));
                            break;
                        }
                        if !self.eat(b']') {
                            return Err(JsonError::Malformed);
                        }
                        finished = JsonValue::List(items);
                    }
                    Frame::Object(mut object, key) => {
                        object.insert(key, finished);
                        if self.eat(b',') {
                            self.skip_whitespace();
                            let key = self.key()?;
                            stack.push(Frame::Object(object, key));
                            break;
                        }
                        if !self.eat(b'}') {
                            return Err(JsonError::Malformed);
                        }
                        finished = JsonValue::Object(object.pairs);
                    }
                }
            }
        }
    }

    fn key(&mut self) -> Result<PyStr, JsonError> {
        if !self.eat(b'"') {
            return Err(JsonError::Malformed);
        }
        let key = self.string()?;
        self.skip_whitespace();
        if !self.eat(b':') {
            return Err(JsonError::Malformed);
        }
        self.skip_whitespace();
        Ok(key)
    }

    fn scalar_or_open(&mut self, stack: &mut Vec<Frame>) -> Result<Option<JsonValue>, JsonError> {
        let Some(first) = self.peek() else {
            return Err(JsonError::Malformed);
        };
        if first == u16::from(b'[') || first == u16::from(b'{') {
            if stack.len() >= MAX_NESTING {
                return Err(JsonError::TooDeep);
            }
            self.position += 1;
            self.skip_whitespace();
            if first == u16::from(b'[') {
                if self.eat(b']') {
                    return Ok(Some(JsonValue::List(Vec::new())));
                }
                stack.push(Frame::List(Vec::new()));
            } else {
                if self.eat(b'}') {
                    return Ok(Some(JsonValue::Object(Vec::new())));
                }
                let key = self.key()?;
                stack.push(Frame::Object(OpenObject::default(), key));
            }
            return Ok(None);
        }
        let value = if self.eat(b'"') {
            JsonValue::Str(self.string()?)
        } else if self.literal("null") {
            JsonValue::Null
        } else if self.literal("true") {
            JsonValue::Bool(true)
        } else if self.literal("false") {
            JsonValue::Bool(false)
        } else if self.literal("NaN") {
            JsonValue::Float(f64::NAN)
        } else if self.literal("Infinity") {
            JsonValue::Float(f64::INFINITY)
        } else if self.literal("-Infinity") {
            JsonValue::Float(f64::NEG_INFINITY)
        } else {
            self.number()?
        };
        Ok(Some(value))
    }

    fn digits(&mut self) -> usize {
        let start = self.position;
        while self.peek().is_some_and(is_digit) {
            self.position += 1;
        }
        self.position - start
    }

    fn number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.position;
        let negative = self.eat(b'-');
        match self.peek() {
            Some(unit) if unit == u16::from(b'0') => self.position += 1,
            Some(unit) if is_digit(unit) => {
                self.digits();
            }
            Some(_) | None => return Err(JsonError::Malformed),
        }
        let integer_end = self.position;
        let mut is_float = false;
        if self.peek() == Some(u16::from(b'.')) && self.at(1).is_some_and(is_digit) {
            self.position += 1;
            self.digits();
            is_float = true;
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            let exponent_start = self.position;
            self.position += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.position += 1;
            }
            if self.digits() == 0 {
                self.position = exponent_start;
            } else {
                is_float = true;
            }
        }
        let text = String::from_utf16_lossy(self.units.get(start..self.position).unwrap_or(&[]));
        if is_float {
            return text
                .parse::<f64>()
                .map(JsonValue::Float)
                .map_err(|_| JsonError::Malformed);
        }
        let digits = String::from_utf16_lossy(
            self.units
                .get(start + usize::from(negative)..integer_end)
                .unwrap_or(&[]),
        );
        if digits.len() > INTEGER_DIGIT_LIMIT {
            return Err(JsonError::IntegerTooLong);
        }
        Ok(JsonValue::Int(if negative && digits != "0" {
            format!("-{digits}")
        } else {
            digits
        }))
    }

    fn hex4(&mut self) -> Result<u16, JsonError> {
        let mut value = 0;
        for offset in 0..4 {
            let digit = self
                .at(offset)
                .and_then(hex_value)
                .ok_or(JsonError::Malformed)?;
            value = value * 16 + digit;
        }
        self.position += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<PyStr, JsonError> {
        let mut units = Vec::new();
        loop {
            let unit = self.peek().ok_or(JsonError::Malformed)?;
            self.position += 1;
            if unit == u16::from(b'"') {
                return Ok(PyStr(units));
            }
            if unit < 0x20 {
                return Err(JsonError::Malformed);
            }
            if unit != u16::from(b'\\') {
                units.push(unit);
                continue;
            }
            let escape = self.peek().ok_or(JsonError::Malformed)?;
            self.position += 1;
            let decoded = match u8::try_from(escape).unwrap_or(0) {
                b'"' => u16::from(b'"'),
                b'\\' => u16::from(b'\\'),
                b'/' => u16::from(b'/'),
                b'b' => 0x08,
                b'f' => 0x0c,
                b'n' => 0x0a,
                b'r' => 0x0d,
                b't' => 0x09,
                b'u' => {
                    let first = self.hex4()?;
                    if (0xd800..=0xdbff).contains(&first)
                        && self.peek() == Some(u16::from(b'\\'))
                        && self.at(1) == Some(u16::from(b'u'))
                    {
                        let resume = self.position;
                        self.position += 2;
                        let second = self.hex4()?;
                        if (0xdc00..=0xdfff).contains(&second) {
                            units.push(first);
                            units.push(second);
                            continue;
                        }
                        self.position = resume;
                    }
                    first
                }
                _ => return Err(JsonError::Malformed),
            };
            units.push(decoded);
        }
    }
}

fn write_string(out: &mut String, text: &PyStr) {
    out.push('"');
    for &unit in text.units() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(char::from(u8::try_from(unit).unwrap_or(b'?'))),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('"');
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dumped {
    Null,
    Int(i64),
    Str(PyStr),
    List(Vec<Dumped>),
    Object(Vec<(&'static str, Dumped)>),
}

fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    out.push_str(&"  ".repeat(depth));
}

fn write_dumped(out: &mut String, value: &Dumped, depth: usize) {
    match value {
        Dumped::Null => out.push_str("null"),
        Dumped::Int(number) => out.push_str(&number.to_string()),
        Dumped::Str(text) => write_string(out, text),
        Dumped::List(items) if items.is_empty() => out.push_str("[]"),
        Dumped::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_dumped(out, item, depth + 1);
            }
            newline(out, depth);
            out.push(']');
        }
        Dumped::Object(pairs) if pairs.is_empty() => out.push_str("{}"),
        Dumped::Object(pairs) => {
            let mut sorted: Vec<&(&str, Dumped)> = pairs.iter().collect();
            sorted.sort_by_key(|(name, _)| *name);
            out.push('{');
            for (index, (name, item)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_string(out, &PyStr::from(*name));
                out.push_str(": ");
                write_dumped(out, item, depth + 1);
            }
            newline(out, depth);
            out.push('}');
        }
    }
}

pub fn dumps_sorted(value: &Dumped) -> String {
    let mut out = String::new();
    write_dumped(&mut out, value, 0);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::{Dumped, JsonError, JsonValue, PyStr, dumps_sorted, loads_bytes, loads_utf8};

    #[test]
    fn python_json_extensions_are_accepted() {
        let value = loads_bytes(b"{\"a\": NaN, \"b\": -Infinity, \"c\": 1e999, \"a\": 2}").unwrap();
        assert_eq!(Some(&JsonValue::Int("2".to_owned())), value.get("a"));
        assert_eq!(Some(&JsonValue::Float(f64::NEG_INFINITY)), value.get("b"));
        assert_eq!(Some(&JsonValue::Float(f64::INFINITY)), value.get("c"));
        let JsonValue::Object(pairs) = value else {
            panic!("{value:?}");
        };
        let keys: Vec<&PyStr> = pairs.iter().map(|(key, _)| key).collect();
        assert_eq!(
            vec![&PyStr::from("a"), &PyStr::from("b"), &PyStr::from("c")],
            keys
        );
    }

    #[test]
    fn lone_surrogates_survive_and_are_written_escaped() {
        let value = loads_bytes(b"{\"a\": \"x\\ud800\\u00e9\"}").unwrap();
        let Some(JsonValue::Str(text)) = value.get("a") else {
            panic!("{value:?}");
        };
        assert_eq!(None, text.to_utf8());
        assert_eq!(
            "{\n  \"a\": \"x\\ud800\\u00e9\"\n}\n",
            dumps_sorted(&Dumped::Object(vec![("a", Dumped::Str(text.clone()))]))
        );
    }

    #[test]
    fn text_documents_refuse_a_byte_order_mark() {
        assert_eq!(Err(JsonError::Malformed), loads_utf8(b"\xef\xbb\xbf{}"));
        assert!(loads_bytes(b"\xef\xbb\xbf{}").is_ok());
        assert_eq!(
            Err(JsonError::Undecodable),
            loads_utf8(b"{\"a\": \"\xff\"}")
        );
    }

    #[test]
    fn nesting_stops_where_python_does() {
        let deep = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(loads_bytes(deep(super::MAX_NESTING).as_bytes()).is_ok());
        assert_eq!(
            Err(JsonError::TooDeep),
            loads_bytes(deep(super::MAX_NESTING + 1).as_bytes())
        );
    }

    #[test]
    fn written_objects_are_sorted_and_indented() {
        let dumped = Dumped::Object(vec![
            ("b", Dumped::List(vec![Dumped::Int(1), Dumped::Null])),
            ("a", Dumped::List(Vec::new())),
            ("c", Dumped::Str(PyStr::from("\u{7f}"))),
        ]);
        assert_eq!(
            "{\n  \"a\": [],\n  \"b\": [\n    1,\n    null\n  ],\n  \"c\": \"\\u007f\"\n}\n",
            dumps_sorted(&dumped)
        );
    }
}
