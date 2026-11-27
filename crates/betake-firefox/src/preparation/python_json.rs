use std::cmp::Ordering;

use betake_protocol::{FiniteF64, Object, Value, encode_frame};

const MAX_NESTING: usize = 1000;
const MAX_INTEGER_DIGITS: usize = 4300;
const INDENT: &str = "  ";
const FRAMED_FLOAT_PREFIX: usize = 4 + b"{\"\":".len();

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Integer(String),
    Float(f64),
    Text(Vec<u16>),
    List(Vec<Json>),
    Dict(Vec<(Vec<u16>, Json)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

pub(crate) fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

impl Json {
    pub(crate) fn text(text: &str) -> Self {
        Self::Text(units(text))
    }

    pub(crate) fn as_text(&self) -> Option<String> {
        match self {
            Self::Text(text) => String::from_utf16(text).ok(),
            Self::Null
            | Self::Bool(_)
            | Self::Integer(_)
            | Self::Float(_)
            | Self::List(_)
            | Self::Dict(_) => None,
        }
    }
}

pub(crate) fn set(items: &mut Vec<(Vec<u16>, Json)>, key: Vec<u16>, value: Json) {
    match items.iter_mut().find(|(name, _)| *name == key) {
        Some((_, existing)) => *existing = value,
        None => items.push((key, value)),
    }
}

pub(crate) fn loads(text: &str) -> Result<Json, Malformed> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        text,
        at: 0,
    };
    reader.skip_whitespace();
    let value = reader.value(0)?;
    reader.skip_whitespace();
    if reader.at == reader.bytes.len() {
        Ok(value)
    } else {
        Err(Malformed)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn take(&mut self, literal: &str) -> bool {
        let found = self
            .bytes
            .get(self.at..)
            .is_some_and(|rest| rest.starts_with(literal.as_bytes()));
        if found {
            self.at += literal.len();
        }
        found
    }

    fn expect(&mut self, byte: u8) -> Result<(), Malformed> {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, Malformed> {
        if depth > MAX_NESTING {
            return Err(Malformed);
        }
        match self.peek() {
            Some(b'"') => self.string().map(Json::Text),
            Some(b'{') => self.dict(depth),
            Some(b'[') => self.list(depth),
            Some(b'n') if self.take("null") => Ok(Json::Null),
            Some(b't') if self.take("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.take("false") => Ok(Json::Bool(false)),
            Some(b'N') if self.take("NaN") => Ok(Json::Float(f64::NAN)),
            Some(b'I') if self.take("Infinity") => Ok(Json::Float(f64::INFINITY)),
            Some(b'-') if self.take("-Infinity") => Ok(Json::Float(f64::NEG_INFINITY)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) | None => Err(Malformed),
        }
    }

    fn dict(&mut self, depth: usize) -> Result<Json, Malformed> {
        self.at += 1;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.take("}") {
            return Ok(Json::Dict(items));
        }
        loop {
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            self.skip_whitespace();
            let value = self.value(depth + 1)?;
            set(&mut items, key, value);
            self.skip_whitespace();
            if self.take("}") {
                return Ok(Json::Dict(items));
            }
            self.expect(b',')?;
            self.skip_whitespace();
        }
    }

    fn list(&mut self, depth: usize) -> Result<Json, Malformed> {
        self.at += 1;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.take("]") {
            return Ok(Json::List(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_whitespace();
            if self.take("]") {
                return Ok(Json::List(items));
            }
            self.expect(b',')?;
            self.skip_whitespace();
        }
    }

    fn string(&mut self) -> Result<Vec<u16>, Malformed> {
        self.expect(b'"')?;
        let mut text = Vec::new();
        let mut characters = self.text.get(self.at..).ok_or(Malformed)?.chars();
        loop {
            let character = characters.next().ok_or(Malformed)?;
            self.at += character.len_utf8();
            match character {
                '"' => return Ok(text),
                '\\' => {
                    let escape = characters.next().ok_or(Malformed)?;
                    self.at += escape.len_utf8();
                    text.push(match escape {
                        '"' => 0x22,
                        '\\' => 0x5c,
                        '/' => 0x2f,
                        'b' => 0x08,
                        'f' => 0x0c,
                        'n' => 0x0a,
                        'r' => 0x0d,
                        't' => 0x09,
                        'u' => {
                            let mut unit = 0_u16;
                            for _ in 0..4 {
                                let digit = characters
                                    .next()
                                    .and_then(|digit| digit.to_digit(16))
                                    .ok_or(Malformed)?;
                                self.at += 1;
                                unit = unit << 4 | u16::try_from(digit).map_err(|_| Malformed)?;
                            }
                            unit
                        }
                        _ => return Err(Malformed),
                    });
                }
                _ if character < ' ' => return Err(Malformed),
                _ => text.extend(character.encode_utf16(&mut [0; 2]).iter()),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Json, Malformed> {
        let start = self.at;
        let negative = self.take("-");
        let whole_start = self.at;
        if !self.take("0") && self.digits() == 0 {
            return Err(Malformed);
        }
        let whole = self.text.get(whole_start..self.at).ok_or(Malformed)?;
        let mut fractional = false;
        let before_fraction = self.at;
        if self.take(".") {
            if self.digits() == 0 {
                self.at = before_fraction;
            } else {
                fractional = true;
            }
        }
        let before_exponent = self.at;
        if self.take("e") || self.take("E") {
            let _ = self.take("+") || self.take("-");
            if self.digits() == 0 {
                self.at = before_exponent;
            } else {
                fractional = true;
            }
        }
        if fractional {
            let literal = self.text.get(start..self.at).ok_or(Malformed)?;
            return literal.parse().map(Json::Float).map_err(|_| Malformed);
        }
        if whole.len() > MAX_INTEGER_DIGITS {
            return Err(Malformed);
        }
        Ok(Json::Integer(if negative && whole != "0" {
            format!("-{whole}")
        } else {
            whole.to_owned()
        }))
    }
}

pub(crate) fn dumps(value: &Json) -> String {
    let mut out = String::new();
    write_value(&mut out, value, None);
    out
}

pub(crate) fn dumps_indented_with_sorted_keys(value: &Json) -> String {
    let mut out = String::new();
    write_value(&mut out, value, Some(0));
    out
}

fn write_value(out: &mut String, value: &Json, level: Option<usize>) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Integer(digits) => out.push_str(digits),
        Json::Float(float) => out.push_str(&float_repr(*float)),
        Json::Text(text) => write_text(out, text),
        Json::List(items) if items.is_empty() => out.push_str("[]"),
        Json::Dict(items) if items.is_empty() => out.push_str("{}"),
        Json::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                separate(out, index, level);
                write_value(out, item, level.map(|level| level + 1));
            }
            close(out, level);
            out.push(']');
        }
        Json::Dict(items) => {
            let mut items: Vec<&(Vec<u16>, Json)> = items.iter().collect();
            if level.is_some() {
                items.sort_by(|(left, _), (right, _)| by_code_point(left, right));
            }
            out.push('{');
            for (index, (key, item)) in items.into_iter().enumerate() {
                separate(out, index, level);
                write_text(out, key);
                out.push_str(": ");
                write_value(out, item, level.map(|level| level + 1));
            }
            close(out, level);
            out.push('}');
        }
    }
}

fn separate(out: &mut String, index: usize, level: Option<usize>) {
    match level {
        Some(level) => {
            if index > 0 {
                out.push(',');
            }
            new_line(out, level + 1);
        }
        None if index > 0 => out.push_str(", "),
        None => {}
    }
}

fn close(out: &mut String, level: Option<usize>) {
    if let Some(level) = level {
        new_line(out, level);
    }
}

fn new_line(out: &mut String, level: usize) {
    out.push('\n');
    out.push_str(&INDENT.repeat(level));
}

fn by_code_point(left: &[u16], right: &[u16]) -> Ordering {
    let code_points = |text: &[u16]| {
        char::decode_utf16(text.iter().copied())
            .map(|unit| unit.map_or_else(|lone| u32::from(lone.unpaired_surrogate()), u32::from))
            .collect::<Vec<u32>>()
    };
    code_points(left).cmp(&code_points(right))
}

fn write_text(out: &mut String, text: &[u16]) {
    out.push('"');
    for &unit in text {
        match u8::try_from(unit) {
            Ok(b'"') => out.push_str("\\\""),
            Ok(b'\\') => out.push_str("\\\\"),
            Ok(b'\n') => out.push_str("\\n"),
            Ok(b'\r') => out.push_str("\\r"),
            Ok(b'\t') => out.push_str("\\t"),
            Ok(0x08) => out.push_str("\\b"),
            Ok(0x0c) => out.push_str("\\f"),
            Ok(byte @ b' '..=b'~') => out.push(char::from(byte)),
            Ok(_) | Err(_) => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

fn float_repr(float: f64) -> String {
    let Some(finite) = FiniteF64::new(float) else {
        return if float.is_nan() {
            "NaN"
        } else if float > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    };
    let mut framed = Object::new();
    framed.insert("", Value::Float(finite));
    encode_frame(&framed)
        .ok()
        .and_then(|frame| {
            let repr = frame.get(FRAMED_FLOAT_PREFIX..frame.len().checked_sub(1)?)?;
            String::from_utf8(repr.to_vec()).ok()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{dumps, loads};

    #[test]
    fn reading_and_writing_agrees_with_python() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/firefox/preparation/text.json");
        let vectors: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let cases = vectors["json"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let written = loads(text).ok().map(|value| dumps(&value));
            assert_eq!(case["dumps"].as_str(), written.as_deref(), "{text:?}");
        }
    }
}
