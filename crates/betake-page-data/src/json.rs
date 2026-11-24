use std::collections::HashMap;

use betake_protocol::{FiniteF64, float_repr};

use crate::text::{PyStr, is_surrogate};

pub const MAX_JSON_NESTING: usize = 900;
pub const INTEGER_DIGIT_LIMIT: usize = 4300;

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Integer(String),
    Float(f64),
    String(PyStr),
    Array(Vec<JsonValue>),
    Object(JsonObject),
}

impl JsonValue {
    pub(crate) fn is_container(&self) -> bool {
        matches!(self, Self::Array(_) | Self::Object(_))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsonObject {
    entries: Vec<(PyStr, JsonValue)>,
    positions: HashMap<PyStr, usize>,
}

impl JsonObject {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: PyStr, value: JsonValue) {
        match self.positions.get(&key) {
            Some(&position) => self.entries[position].1 = value,
            None => {
                self.positions.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    pub fn get(&self, key: &PyStr) -> Option<&JsonValue> {
        let &position = self.positions.get(key)?;
        Some(&self.entries[position].1)
    }

    pub fn get_mut(&mut self, key: &PyStr) -> Option<&mut JsonValue> {
        let &position = self.positions.get(key)?;
        Some(&mut self.entries[position].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&PyStr, &JsonValue)> {
        self.entries.iter().map(|(name, value)| (name, value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl FromIterator<(PyStr, JsonValue)> for JsonObject {
    fn from_iter<I: IntoIterator<Item = (PyStr, JsonValue)>>(pairs: I) -> Self {
        let mut object = Self::new();
        for (key, value) in pairs {
            object.insert(key, value);
        }
        object
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JsonError {
    #[error("{message}: line {line} column {column} (char {position})")]
    Decode {
        message: &'static str,
        line: usize,
        column: usize,
        position: usize,
    },
    #[error(
        "Exceeds the limit ({INTEGER_DIGIT_LIMIT} digits) for integer string conversion: \
         value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
    )]
    IntegerTooLong { digits: usize },
    #[error("JSON nests deeper than {MAX_JSON_NESTING} levels")]
    TooDeep,
    #[error("the body is not text in the encoding JSON detection chose")]
    Encoding,
    #[error("Out of range float values are not JSON compliant")]
    OutOfRangeFloat,
    #[error("the text holds a lone surrogate that UTF-8 cannot encode")]
    LoneSurrogate,
}

const QUOTE: u32 = b'"' as u32;
const BACKSLASH: u32 = b'\\' as u32;
const NEWLINE: u32 = b'\n' as u32;

fn is_json_whitespace(point: u32) -> bool {
    matches!(point, 0x20 | 0x09 | 0x0A | 0x0D)
}

fn is_ascii_digit(point: u32) -> bool {
    (u32::from(b'0')..=u32::from(b'9')).contains(&point)
}

fn ascii(point: u32) -> Option<u8> {
    u8::try_from(point).ok().filter(u8::is_ascii)
}

pub(crate) fn decode_error(message: &'static str, document: &[u32], position: usize) -> JsonError {
    let before = document.get(..position).unwrap_or(document);
    let line = before.iter().filter(|&&point| point == NEWLINE).count() + 1;
    let column = match before.iter().rposition(|&point| point == NEWLINE) {
        Some(newline) => position - newline,
        None => position + 1,
    };
    JsonError::Decode {
        message,
        line,
        column,
        position,
    }
}

enum Failure {
    Error(JsonError),
    NoValue(usize),
}

impl From<JsonError> for Failure {
    fn from(error: JsonError) -> Self {
        Self::Error(error)
    }
}

enum Frame {
    Array(Vec<JsonValue>),
    Object(JsonObject, PyStr),
}

struct Scanner<'a> {
    text: &'a [u32],
}

impl Scanner<'_> {
    fn at(&self, index: usize) -> Option<u32> {
        self.text.get(index).copied()
    }

    fn is(&self, index: usize, expected: u8) -> bool {
        self.at(index) == Some(u32::from(expected))
    }

    fn skip_whitespace(&self, mut index: usize) -> usize {
        while self.at(index).is_some_and(is_json_whitespace) {
            index += 1;
        }
        index
    }

    fn error(&self, message: &'static str, position: usize) -> Failure {
        Failure::Error(decode_error(message, self.text, position))
    }

    fn scan(&self, start: usize) -> Result<(JsonValue, usize), Failure> {
        let mut stack: Vec<Frame> = Vec::new();
        let mut index = start;
        loop {
            let (mut value, mut end) = match self.at(index) {
                Some(point) if point == u32::from(b'[') || point == u32::from(b'{') => {
                    if stack.len() >= MAX_JSON_NESTING {
                        return Err(Failure::Error(JsonError::TooDeep));
                    }
                    let inside = self.skip_whitespace(index + 1);
                    if point == u32::from(b'[') {
                        if self.is(inside, b']') {
                            (JsonValue::Array(Vec::new()), inside + 1)
                        } else {
                            stack.push(Frame::Array(Vec::new()));
                            index = inside;
                            continue;
                        }
                    } else if self.is(inside, b'}') {
                        (JsonValue::Object(JsonObject::new()), inside + 1)
                    } else {
                        let (key, after) = self.object_key(inside)?;
                        stack.push(Frame::Object(JsonObject::new(), key));
                        index = after;
                        continue;
                    }
                }
                Some(_) | None => self.scalar(index)?,
            };
            loop {
                let Some(frame) = stack.last_mut() else {
                    return Ok((value, end));
                };
                let next = self.skip_whitespace(end);
                let closing = match frame {
                    Frame::Array(items) => {
                        items.push(value);
                        b']'
                    }
                    Frame::Object(object, key) => {
                        object.insert(std::mem::take(key), value);
                        b'}'
                    }
                };
                if self.is(next, closing) {
                    value = match stack.pop() {
                        Some(Frame::Array(items)) => JsonValue::Array(items),
                        Some(Frame::Object(object, _)) => JsonValue::Object(object),
                        None => return Err(self.error("Expecting value", next)),
                    };
                    end = next + 1;
                    continue;
                }
                if !self.is(next, b',') {
                    return Err(self.error("Expecting ',' delimiter", next));
                }
                let after = self.skip_whitespace(next + 1);
                if let Some(Frame::Object(_, key)) = stack.last_mut() {
                    let (name, value_start) = self.object_key(after)?;
                    *key = name;
                    index = value_start;
                } else {
                    index = after;
                }
                break;
            }
        }
    }

    fn object_key(&self, index: usize) -> Result<(PyStr, usize), Failure> {
        if !self.is(index, b'"') {
            return Err(self.error("Expecting property name enclosed in double quotes", index));
        }
        let (key, after) = self.string(index + 1)?;
        let colon = self.skip_whitespace(after);
        if !self.is(colon, b':') {
            return Err(self.error("Expecting ':' delimiter", colon));
        }
        Ok((key, self.skip_whitespace(colon + 1)))
    }

    fn matches_word(&self, index: usize, word: &str) -> bool {
        word.bytes()
            .enumerate()
            .all(|(offset, byte)| self.is(index + offset, byte))
    }

    fn scalar(&self, index: usize) -> Result<(JsonValue, usize), Failure> {
        let length = self.text.len();
        let word = |text: &str| index + text.len() <= length && self.matches_word(index, text);
        match self.at(index).and_then(ascii) {
            None => {}
            Some(b'"') => {
                let (text, end) = self.string(index + 1)?;
                return Ok((JsonValue::String(text), end));
            }
            Some(b'n') if word("null") => return Ok((JsonValue::Null, index + 4)),
            Some(b't') if word("true") => return Ok((JsonValue::Bool(true), index + 4)),
            Some(b'f') if word("false") => return Ok((JsonValue::Bool(false), index + 5)),
            Some(b'N') if word("NaN") => return Ok((JsonValue::Float(f64::NAN), index + 3)),
            Some(b'I') if word("Infinity") => {
                return Ok((JsonValue::Float(f64::INFINITY), index + 8));
            }
            Some(b'-') if word("-Infinity") => {
                return Ok((JsonValue::Float(f64::NEG_INFINITY), index + 9));
            }
            Some(_) => {}
        }
        self.number(index)
    }

    fn digits_from(&self, mut index: usize) -> usize {
        while self.at(index).is_some_and(is_ascii_digit) {
            index += 1;
        }
        index
    }

    fn number(&self, start: usize) -> Result<(JsonValue, usize), Failure> {
        let last = self.text.len().checked_sub(1);
        let mut index = start;
        if self.is(index, b'-') {
            index += 1;
            if last.is_none_or(|last| index > last) {
                return Err(Failure::NoValue(start));
            }
        }
        match self.at(index) {
            Some(point) if (u32::from(b'1')..=u32::from(b'9')).contains(&point) => {
                index = self.digits_from(index + 1);
            }
            Some(point) if point == u32::from(b'0') => index += 1,
            Some(_) | None => return Err(Failure::NoValue(start)),
        }
        let mut is_float = false;
        let before_end = |index: usize| last.is_some_and(|last| index < last);
        if before_end(index)
            && self.is(index, b'.')
            && self.at(index + 1).is_some_and(is_ascii_digit)
        {
            is_float = true;
            index = self.digits_from(index + 2);
        }
        if before_end(index) && (self.is(index, b'e') || self.is(index, b'E')) {
            let exponent_start = index;
            index += 1;
            if before_end(index) && (self.is(index, b'-') || self.is(index, b'+')) {
                index += 1;
            }
            index = self.digits_from(index);
            if index
                .checked_sub(1)
                .and_then(|previous| self.at(previous))
                .is_some_and(is_ascii_digit)
            {
                is_float = true;
            } else {
                index = exponent_start;
            }
        }
        let literal: String = self
            .text
            .get(start..index)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&point| ascii(point).map(char::from))
            .collect();
        if is_float {
            let value = literal.parse::<f64>().unwrap_or(f64::NAN);
            return Ok((JsonValue::Float(value), index));
        }
        let digits = literal.trim_start_matches('-');
        if digits.len() > INTEGER_DIGIT_LIMIT {
            return Err(Failure::Error(JsonError::IntegerTooLong {
                digits: digits.len(),
            }));
        }
        let canonical = if digits == "0" {
            digits.to_owned()
        } else {
            literal
        };
        Ok((JsonValue::Integer(canonical), index))
    }

    fn hex_quad(&self, from: usize) -> Option<u32> {
        (from..from + 4).try_fold(0, |total, index| {
            self.at(index)
                .and_then(char::from_u32)
                .and_then(|character| character.to_digit(16))
                .map(|digit| total << 4 | digit)
        })
    }

    fn string(&self, begin_after_quote: usize) -> Result<(PyStr, usize), Failure> {
        let begin = begin_after_quote - 1;
        let length = self.text.len();
        let mut out = PyStr::new();
        let mut end = begin_after_quote;
        loop {
            let mut next = end;
            let mut found = None;
            while let Some(point) = self.at(next) {
                if point == QUOTE || point == BACKSLASH {
                    found = Some(point);
                    break;
                }
                if point <= 0x1F {
                    return Err(self.error("Invalid control character at", next));
                }
                next += 1;
            }
            let Some(point) = found else {
                return Err(self.error("Unterminated string starting at", begin));
            };
            for &chunk in self.text.get(end..next).unwrap_or(&[]) {
                out.push(chunk);
            }
            next += 1;
            if point == QUOTE {
                return Ok((out, next));
            }
            let Some(escape) = self.at(next) else {
                return Err(self.error("Unterminated string starting at", begin));
            };
            if escape != u32::from(b'u') {
                end = next + 1;
                let decoded = match ascii(escape) {
                    Some(b'"') => QUOTE,
                    Some(b'\\') => BACKSLASH,
                    Some(b'/') => u32::from(b'/'),
                    Some(b'b') => 0x08,
                    Some(b'f') => 0x0C,
                    Some(b'n') => NEWLINE,
                    Some(b'r') => 0x0D,
                    Some(b't') => 0x09,
                    Some(_) | None => return Err(self.error("Invalid \\escape", end - 2)),
                };
                out.push(decoded);
                continue;
            }
            next += 1;
            end = next + 4;
            if end >= length {
                return Err(self.error("Invalid \\uXXXX escape", next - 1));
            }
            let Some(mut decoded) = self.hex_quad(next) else {
                return Err(self.error("Invalid \\uXXXX escape", end - 5));
            };
            if (0xD800..=0xDBFF).contains(&decoded)
                && end + 6 < length
                && self.is(end, b'\\')
                && self.is(end + 1, b'u')
            {
                let Some(low) = self.hex_quad(end + 2) else {
                    return Err(self.error("Invalid \\uXXXX escape", end + 1));
                };
                if (0xDC00..=0xDFFF).contains(&low) {
                    decoded = 0x1_0000 + ((decoded - 0xD800) << 10) + (low - 0xDC00);
                    end += 6;
                }
            }
            out.push(decoded);
        }
    }
}

fn finish(
    text: &[u32],
    result: Result<(JsonValue, usize), Failure>,
) -> Result<(JsonValue, usize), JsonError> {
    result.map_err(|failure| match failure {
        Failure::Error(error) => error,
        Failure::NoValue(position) => decode_error("Expecting value", text, position),
    })
}

pub fn raw_decode(text: &[u32], start: usize) -> Result<(JsonValue, usize), JsonError> {
    let scanner = Scanner { text };
    let result = if start >= text.len() {
        Err(Failure::NoValue(start))
    } else {
        scanner.scan(start)
    };
    finish(text, result)
}

pub fn loads_text(text: &[u32]) -> Result<JsonValue, JsonError> {
    if text.first() == Some(&0xFEFF) {
        return Err(decode_error(
            "Unexpected UTF-8 BOM (decode using utf-8-sig)",
            text,
            0,
        ));
    }
    decode_document(text)
}

fn decode_document(text: &[u32]) -> Result<JsonValue, JsonError> {
    let scanner = Scanner { text };
    let start = scanner.skip_whitespace(0);
    let (value, end) = raw_decode(text, start)?;
    let end = scanner.skip_whitespace(end);
    if end != text.len() {
        return Err(decode_error("Extra data", text, end));
    }
    Ok(value)
}

pub fn loads_bytes(body: &[u8]) -> Result<JsonValue, JsonError> {
    decode_document(&detect_and_decode(body).ok_or(JsonError::Encoding)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf32,
    Utf16,
    Utf8Sig,
    Utf16Be,
    Utf16Le,
    Utf32Be,
    Utf32Le,
    Utf8,
}

fn detect_encoding(body: &[u8]) -> Encoding {
    if body.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) || body.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return Encoding::Utf32;
    }
    if body.starts_with(&[0xFE, 0xFF]) || body.starts_with(&[0xFF, 0xFE]) {
        return Encoding::Utf16;
    }
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Encoding::Utf8Sig;
    }
    match *body {
        [0, 0, _, _, ..] => Encoding::Utf32Be,
        [0, _, _, _, ..] => Encoding::Utf16Be,
        [_, 0, 0, 0, ..] => Encoding::Utf32Le,
        [_, 0, _, _, ..] => Encoding::Utf16Le,
        [0, _] => Encoding::Utf16Be,
        [_, 0] => Encoding::Utf16Le,
        _ => Encoding::Utf8,
    }
}

fn detect_and_decode(body: &[u8]) -> Option<Vec<u32>> {
    match detect_encoding(body) {
        Encoding::Utf8 => PyStr::from_surrogatepass(body).map(|text| text.to_code_points()),
        Encoding::Utf8Sig => PyStr::from_surrogatepass(body.get(3..).unwrap_or(&[]))
            .map(|text| text.to_code_points()),
        Encoding::Utf16 => {
            let big_endian = body.starts_with(&[0xFE, 0xFF]);
            utf16(body.get(2..).unwrap_or(&[]), big_endian)
        }
        Encoding::Utf16Be => utf16(body, true),
        Encoding::Utf16Le => utf16(body, false),
        Encoding::Utf32 => {
            let big_endian = body.starts_with(&[0x00, 0x00, 0xFE, 0xFF]);
            utf32(body.get(4..).unwrap_or(&[]), big_endian)
        }
        Encoding::Utf32Be => utf32(body, true),
        Encoding::Utf32Le => utf32(body, false),
    }
}

fn utf16(body: &[u8], big_endian: bool) -> Option<Vec<u32>> {
    if !body.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| match *pair {
            [first, second] if big_endian => u16::from_be_bytes([first, second]),
            [first, second] => u16::from_le_bytes([first, second]),
            _ => 0,
        })
        .collect();
    Some(PyStr::from_utf16(&units).to_code_points())
}

fn utf32(body: &[u8], big_endian: bool) -> Option<Vec<u32>> {
    if !body.len().is_multiple_of(4) {
        return None;
    }
    body.chunks_exact(4)
        .map(|quad| {
            let point = match *quad {
                [a, b, c, d] if big_endian => u32::from_be_bytes([a, b, c, d]),
                [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
                _ => 0,
            };
            (point <= 0x10_FFFF).then_some(point)
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub struct DumpOptions {
    pub ensure_ascii: bool,
    pub indent: Option<usize>,
    pub item_separator: &'static str,
    pub key_separator: &'static str,
    pub allow_nan: bool,
}

impl DumpOptions {
    pub const DEFAULT: Self = Self {
        ensure_ascii: true,
        indent: None,
        item_separator: ", ",
        key_separator: ": ",
        allow_nan: true,
    };

    pub const COMPACT: Self = Self {
        ensure_ascii: false,
        indent: None,
        item_separator: ",",
        key_separator: ":",
        allow_nan: true,
    };

    pub const INDENTED: Self = Self {
        ensure_ascii: false,
        indent: Some(1),
        item_separator: ",",
        key_separator: ": ",
        allow_nan: true,
    };
}

pub(crate) fn float_text(value: f64, allow_nan: bool) -> Result<String, JsonError> {
    match FiniteF64::new(value) {
        Some(finite) => Ok(float_repr(finite)),
        None if !allow_nan => Err(JsonError::OutOfRangeFloat),
        None if value.is_nan() => Ok("NaN".to_owned()),
        None if value > 0.0 => Ok("Infinity".to_owned()),
        None => Ok("-Infinity".to_owned()),
    }
}

pub(crate) fn push_json_string(out: &mut PyStr, text: &PyStr, ensure_ascii: bool) {
    out.push(QUOTE);
    for point in text.code_points() {
        match ascii(point) {
            Some(b'"') => out.push_str("\\\""),
            Some(b'\\') => out.push_str("\\\\"),
            Some(b'\n') => out.push_str("\\n"),
            Some(b'\r') => out.push_str("\\r"),
            Some(b'\t') => out.push_str("\\t"),
            Some(0x08) => out.push_str("\\b"),
            Some(0x0C) => out.push_str("\\f"),
            Some(byte @ b' '..=b'~') => out.push(u32::from(byte)),
            Some(_) | None if point < 0x20 => out.push_str(&format!("\\u{point:04x}")),
            Some(_) | None if !ensure_ascii => out.push(point),
            Some(_) | None if point >= 0x1_0000 && !is_surrogate(point) => {
                let offset = point - 0x1_0000;
                let high = 0xD800 | (offset >> 10);
                let low = 0xDC00 | (offset & 0x3FF);
                out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
            }
            Some(_) | None => out.push_str(&format!("\\u{point:04x}")),
        }
    }
    out.push(QUOTE);
}

pub fn dumps(value: &JsonValue, options: DumpOptions) -> Result<PyStr, JsonError> {
    let mut out = PyStr::new();
    write_value(&mut out, value, options, 0)?;
    Ok(out)
}

fn newline(out: &mut PyStr, options: DumpOptions, level: usize) {
    if let Some(indent) = options.indent {
        out.push(NEWLINE);
        for _ in 0..indent * level {
            out.push(u32::from(b' '));
        }
    }
}

fn write_value(
    out: &mut PyStr,
    value: &JsonValue,
    options: DumpOptions,
    level: usize,
) -> Result<(), JsonError> {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Integer(digits) => out.push_str(digits),
        JsonValue::Float(float) => out.push_str(&float_text(*float, options.allow_nan)?),
        JsonValue::String(text) => push_json_string(out, text, options.ensure_ascii),
        JsonValue::Array(items) if items.is_empty() => out.push_str("[]"),
        JsonValue::Array(items) => {
            out.push(u32::from(b'['));
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(options.item_separator);
                }
                newline(out, options, level + 1);
                write_value(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push(u32::from(b']'));
        }
        JsonValue::Object(object) if object.is_empty() => out.push_str("{}"),
        JsonValue::Object(object) => {
            out.push(u32::from(b'{'));
            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    out.push_str(options.item_separator);
                }
                newline(out, options, level + 1);
                push_json_string(out, key, options.ensure_ascii);
                out.push_str(options.key_separator);
                write_value(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push(u32::from(b'}'));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{JsonError, JsonValue, MAX_JSON_NESTING, loads_text};

    fn points(text: &str) -> Vec<u32> {
        text.chars().map(u32::from).collect()
    }

    #[test]
    fn nesting_past_the_limit_is_refused_without_recursion() {
        let at_limit = format!(
            "{}{}",
            "[".repeat(MAX_JSON_NESTING),
            "]".repeat(MAX_JSON_NESTING)
        );
        assert!(matches!(
            loads_text(&points(&at_limit)),
            Ok(JsonValue::Array(_))
        ));
        let past = "[".repeat(200_000);
        assert_eq!(Err(JsonError::TooDeep), loads_text(&points(&past)));
    }
}
