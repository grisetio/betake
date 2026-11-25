use std::collections::HashSet;

use crate::value::{FiniteF64, Integer, JsonString, Object, Value};

pub const MAX_NESTING: usize = 1000;
const INTEGER_DIGIT_LIMIT: usize = 4300;
const NON_FINITE_LITERALS: [&str; 3] = ["NaN", "Infinity", "-Infinity"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateKeys {
    Refused,
    LastWins,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameProblem {
    ShortPrefix,
    LengthMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error("payload is not valid UTF-8 after byte {valid_up_to}")]
    InvalidUtf8 { valid_up_to: usize },
    #[error("{expected} at byte {position}")]
    MalformedJson {
        expected: &'static str,
        position: usize,
    },
    #[error("duplicate object key {key:?}", key = .key.to_string())]
    DuplicateKey { key: JsonString },
    #[error("non-finite number {literal}")]
    NonFiniteNumber { literal: String },
    #[error("message is {python_type}, not an object")]
    NotAnObject { python_type: &'static str },
    #[error("{}", match .problem {
        FrameProblem::ShortPrefix => "frame is shorter than its four-byte length prefix",
        FrameProblem::LengthMismatch => "frame length prefix does not match the payload size",
    })]
    MalformedFrame { problem: FrameProblem },
    #[error("declared frame of {declared} bytes exceeds the {limit}-byte limit")]
    FrameTooLarge { declared: u64, limit: usize },
}

impl Violation {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::MalformedJson { .. } => "malformed_json",
            Self::DuplicateKey { .. } => "duplicate_key",
            Self::NonFiniteNumber { .. } => "non_finite_number",
            Self::NotAnObject { .. } => "not_an_object",
            Self::MalformedFrame { .. } => "malformed_frame",
            Self::FrameTooLarge { .. } => "frame_too_large",
        }
    }
}

pub(crate) fn parse_object(text: &str, duplicates: DuplicateKeys) -> Result<Object, Violation> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        position: 0,
        duplicates,
    };
    parser.skip_whitespace();
    let value = parser.value(0)?;
    parser.skip_whitespace();
    if parser.position != parser.bytes.len() {
        return Err(parser.malformed("end of data"));
    }
    match value {
        Value::Object(object) => Ok(object),
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)) => Err(Violation::NotAnObject {
            python_type: other.python_type(),
        }),
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    position: usize,
    duplicates: DuplicateKeys,
}

impl Parser<'_> {
    fn malformed(&self, expected: &'static str) -> Violation {
        Violation::MalformedJson {
            expected,
            position: self.position,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn rest(&self) -> &[u8] {
        self.bytes.get(self.position..).unwrap_or_default()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn expect(&mut self, byte: u8, expected: &'static str) -> Result<(), Violation> {
        if self.peek() == Some(byte) {
            self.position += 1;
            Ok(())
        } else {
            Err(self.malformed(expected))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, Violation> {
        if let Some(literal) = NON_FINITE_LITERALS
            .into_iter()
            .find(|literal| self.rest().starts_with(literal.as_bytes()))
        {
            return Err(Violation::NonFiniteNumber {
                literal: literal.to_owned(),
            });
        }
        match self.peek() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(Value::String),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) | None => Err(self.malformed("a value")),
        }
    }

    fn literal(&mut self, word: &'static str, value: Value) -> Result<Value, Violation> {
        if self.rest().starts_with(word.as_bytes()) {
            self.position += word.len();
            Ok(value)
        } else {
            Err(self.malformed("a value"))
        }
    }

    fn enter(&self, depth: usize) -> Result<(), Violation> {
        if depth > MAX_NESTING {
            Err(self.malformed("nesting no deeper than the limit"))
        } else {
            Ok(())
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, Violation> {
        self.enter(depth)?;
        self.position += 1;
        self.skip_whitespace();
        let mut pairs = Vec::new();
        if self.peek() == Some(b'}') {
            self.position += 1;
            return Ok(Value::Object(Object::new()));
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err(self.malformed("a property name in double quotes"));
            }
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':', "':' delimiter")?;
            self.skip_whitespace();
            let value = self.value(depth)?;
            pairs.push((key, value));
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                    self.skip_whitespace();
                }
                Some(b'}') => {
                    self.position += 1;
                    break;
                }
                Some(_) | None => return Err(self.malformed("',' delimiter")),
            }
        }
        match self.duplicates {
            DuplicateKeys::Refused => {
                let mut seen = HashSet::new();
                if let Some((key, _)) = pairs.iter().find(|(key, _)| !seen.insert(key)) {
                    return Err(Violation::DuplicateKey { key: key.clone() });
                }
                Ok(Value::Object(Object::from_unique_pairs(pairs)))
            }
            DuplicateKeys::LastWins => {
                let mut object = Object::new();
                for (key, value) in pairs {
                    object.insert(key, value);
                }
                Ok(Value::Object(object))
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, Violation> {
        self.enter(depth)?;
        self.position += 1;
        self.skip_whitespace();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.position += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                    self.skip_whitespace();
                }
                Some(b']') => {
                    self.position += 1;
                    return Ok(Value::Array(items));
                }
                Some(_) | None => return Err(self.malformed("',' delimiter")),
            }
        }
    }

    fn string(&mut self) -> Result<JsonString, Violation> {
        self.position += 1;
        let mut units = Vec::new();
        let mut run_start = self.position;
        loop {
            let Some(byte) = self.peek() else {
                return Err(self.malformed("a closing quotation mark"));
            };
            if byte == b'"' || byte == b'\\' || byte < 0x20 {
                let run = self.bytes.get(run_start..self.position).unwrap_or_default();
                let text = std::str::from_utf8(run)
                    .map_err(|_| self.malformed("text on character boundaries"))?;
                units.extend(text.encode_utf16());
            }
            match byte {
                b'"' => {
                    self.position += 1;
                    return Ok(JsonString::from_units(units));
                }
                b'\\' => {
                    self.position += 1;
                    units.push(self.escape()?);
                    run_start = self.position;
                }
                0x00..=0x1f => return Err(self.malformed("no control character in a string")),
                _ => self.position += 1,
            }
        }
    }

    fn escape(&mut self) -> Result<u16, Violation> {
        let unit = match self.peek() {
            Some(b'"') => u16::from(b'"'),
            Some(b'\\') => u16::from(b'\\'),
            Some(b'/') => u16::from(b'/'),
            Some(b'b') => 0x08,
            Some(b'f') => 0x0c,
            Some(b'n') => u16::from(b'\n'),
            Some(b'r') => u16::from(b'\r'),
            Some(b't') => u16::from(b'\t'),
            Some(b'u') => return self.unicode_escape(),
            Some(_) | None => return Err(self.malformed("a valid escape")),
        };
        self.position += 1;
        Ok(unit)
    }

    fn unicode_escape(&mut self) -> Result<u16, Violation> {
        let digits = self
            .bytes
            .get(self.position + 1..self.position + 5)
            .ok_or_else(|| self.malformed("a \\uXXXX escape"))?;
        let mut unit: u16 = 0;
        for digit in digits {
            let nibble = char::from(*digit)
                .to_digit(16)
                .ok_or_else(|| self.malformed("a \\uXXXX escape"))?;
            unit = unit * 16 + u16::try_from(nibble).map_err(|_| self.malformed("a hex digit"))?;
        }
        self.position += 5;
        Ok(unit)
    }

    fn digits(&mut self) -> usize {
        let start = self.position;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.position += 1;
        }
        self.position - start
    }

    fn number(&mut self) -> Result<Value, Violation> {
        let start = self.position;
        let negative = self.peek() == Some(b'-');
        if negative {
            self.position += 1;
        }
        let integer_start = self.position;
        match self.peek() {
            Some(b'0') => self.position += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            Some(_) | None => return Err(self.malformed("a value")),
        }
        let integer_end = self.position;
        let mut is_float = false;
        if self.peek() == Some(b'.')
            && matches!(self.bytes.get(self.position + 1), Some(b'0'..=b'9'))
        {
            self.position += 1;
            self.digits();
            is_float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let before_exponent = self.position;
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if self.digits() == 0 {
                self.position = before_exponent;
            } else {
                is_float = true;
            }
        }
        let literal = self.bytes.get(start..self.position).unwrap_or_default();
        let literal =
            std::str::from_utf8(literal).map_err(|_| self.malformed("an ASCII number"))?;
        if is_float {
            let parsed: f64 = literal.parse().map_err(|_| self.malformed("a number"))?;
            return FiniteF64::new(parsed).map(Value::Float).ok_or_else(|| {
                Violation::NonFiniteNumber {
                    literal: literal.to_owned(),
                }
            });
        }
        if integer_end - integer_start > INTEGER_DIGIT_LIMIT {
            return Err(self.malformed("an integer within the digit limit"));
        }
        let digits = literal.trim_start_matches('-');
        Ok(Value::Integer(Integer::from_literal(negative, digits)))
    }
}

#[cfg(test)]
mod tests {
    use super::{DuplicateKeys, MAX_NESTING, Violation, parse_object};
    use crate::value::Value;

    fn parse_strict(text: &str) -> Result<crate::value::Object, Violation> {
        parse_object(text, DuplicateKeys::Refused)
    }

    fn nested(depth: usize) -> String {
        let arrays = depth - 1;
        format!("{{\"a\":{}{}}}", "[".repeat(arrays), "]".repeat(arrays))
    }

    #[test]
    fn nesting_at_the_limit_parses() {
        assert!(parse_strict(&nested(MAX_NESTING)).is_ok());
    }

    #[test]
    fn nesting_past_the_limit_is_malformed() {
        let refused = parse_strict(&nested(MAX_NESTING + 1)).map_err(|error| error.reason());
        assert_eq!(Err("malformed_json"), refused);
    }

    #[test]
    fn every_reason_is_a_stable_protocol_code() {
        let duplicate = parse_strict(r#"{"a":1,"a":2}"#).err();
        assert_eq!(
            Some("duplicate_key"),
            duplicate.as_ref().map(Violation::reason)
        );
        assert_eq!(
            Some("duplicate object key \"a\"".to_owned()),
            duplicate.map(|error| error.to_string())
        );
    }

    #[test]
    fn a_repeated_key_keeps_its_first_place_and_its_last_value_as_python_does() {
        let object = parse_object(
            r#"{"a":1,"b":2,"a":{"c":3,"c":true}}"#,
            DuplicateKeys::LastWins,
        )
        .unwrap();
        let keys: Vec<String> = object.iter().map(|(key, _)| key.to_string()).collect();
        assert_eq!(vec!["a", "b"], keys);
        let Some(Value::Object(nested)) = object.get("a") else {
            panic!("a is not an object")
        };
        assert_eq!(Some(&Value::Bool(true)), nested.get("c"));
        assert_eq!(1, nested.len());
    }
}
