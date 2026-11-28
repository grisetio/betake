use std::cmp::Ordering;
use std::fmt::Write as _;

use thiserror::Error;

const MAX_NESTING: usize = 990;
const SMALLEST_FIXED_EXPONENT: i32 = -4;
const LARGEST_FIXED_EXPONENT: i32 = 15;

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JsonError {
    #[error("the JSON is not UTF-8")]
    NotUtf8,
    #[error("the JSON has {0} at byte {1}")]
    Unexpected(&'static str, usize),
    #[error("the JSON nests deeper than {MAX_NESTING} levels")]
    TooDeep,
    #[error("the JSON has an integer beyond 128 bits")]
    IntegerTooLarge,
    #[error("the JSON has a lone surrogate at byte {0}")]
    LoneSurrogate(usize),
    #[error("out of range float values are not JSON compliant")]
    NotFinite,
}

#[derive(Debug, Clone, Copy)]
pub enum Style {
    Compact,
    Spaced,
}

impl Style {
    const fn separators(self) -> (&'static str, &'static str) {
        match self {
            Self::Compact => (",", ":"),
            Self::Spaced => (", ", ": "),
        }
    }
}

impl Value {
    pub fn object(entries: impl IntoIterator<Item = (&'static str, Self)>) -> Self {
        Self::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        )
    }

    pub fn text(text: &str) -> Self {
        Self::Str(text.to_owned())
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::Array(_) => None,
        }
    }

    pub fn insert(entries: &mut Vec<(String, Self)>, key: &str, value: Self) {
        match entries.iter_mut().find(|(name, _)| name == key) {
            Some((_, slot)) => *slot = value,
            None => entries.push((key.to_owned(), value)),
        }
    }

    pub fn remove(entries: &mut Vec<(String, Self)>, key: &str) -> Option<Self> {
        let index = entries.iter().position(|(name, _)| name == key)?;
        Some(entries.remove(index).1)
    }

    pub const fn hashable(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Object(_))
    }

    pub fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(flag) => *flag,
            Self::Int(number) => *number != 0,
            Self::Float(number) => *number != 0.0,
            Self::Str(text) => !text.is_empty(),
            Self::Array(items) => !items.is_empty(),
            Self::Object(entries) => !entries.is_empty(),
        }
    }

    fn number(&self) -> Option<Number> {
        match self {
            Self::Bool(flag) => Some(Number::Int(i128::from(*flag))),
            Self::Int(number) => Some(Number::Int(*number)),
            Self::Float(number) => Some(Number::Float(*number)),
            Self::Null | Self::Str(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    pub fn equals(&self, other: &Self) -> bool {
        if let (Some(left), Some(right)) = (self.number(), other.number()) {
            return left.compare(right) == Some(Ordering::Equal);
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
                    && left.iter().all(|(key, value)| {
                        other_value(right, key).is_some_and(|other| value.equals(other))
                    })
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

    pub fn exceeds(&self, other: &Self) -> Option<bool> {
        if let (Some(left), Some(right)) = (self.number(), other.number()) {
            return Some(left.compare(right) == Some(Ordering::Greater));
        }
        match (self, other) {
            (Self::Str(left), Self::Str(right)) => Some(left > right),
            (
                Self::Null
                | Self::Bool(_)
                | Self::Int(_)
                | Self::Float(_)
                | Self::Str(_)
                | Self::Array(_)
                | Self::Object(_),
                _,
            ) => None,
        }
    }

    pub fn shown(&self) -> String {
        match self {
            Self::Str(text) => text.clone(),
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Array(_)
            | Self::Object(_) => self.repr(),
        }
    }

    fn repr(&self) -> String {
        match self {
            Self::Null => "None".to_owned(),
            Self::Bool(true) => "True".to_owned(),
            Self::Bool(false) => "False".to_owned(),
            Self::Int(number) => number.to_string(),
            Self::Float(number) => float_repr(*number),
            Self::Str(text) => string_repr(text),
            Self::Array(items) => {
                let shown: Vec<String> = items.iter().map(Self::repr).collect();
                format!("[{}]", shown.join(", "))
            }
            Self::Object(entries) => {
                let shown: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| format!("{}: {}", string_repr(key), value.repr()))
                    .collect();
                format!("{{{}}}", shown.join(", "))
            }
        }
    }

    pub fn dump(&self, style: Style, allow_nan: bool) -> Result<String, JsonError> {
        let mut out = String::new();
        self.write(&mut out, style.separators(), allow_nan)?;
        Ok(out)
    }

    fn write(
        &self,
        out: &mut String,
        separators: (&str, &str),
        allow_nan: bool,
    ) -> Result<(), JsonError> {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(number) => out.push_str(&number.to_string()),
            Self::Float(number) if number.is_finite() => out.push_str(&float_repr(*number)),
            Self::Float(_) if !allow_nan => return Err(JsonError::NotFinite),
            Self::Float(number) if number.is_nan() => out.push_str("NaN"),
            Self::Float(number) if *number > 0.0 => out.push_str("Infinity"),
            Self::Float(_) => out.push_str("-Infinity"),
            Self::Str(text) => write_string(out, text),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(separators.0);
                    }
                    item.write(out, separators, allow_nan)?;
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push_str(separators.0);
                    }
                    write_string(out, key);
                    out.push_str(separators.1);
                    value.write(out, separators, allow_nan)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }
}

fn other_value<'a>(entries: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    entries
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

#[derive(Debug, Clone, Copy)]
enum Number {
    Int(i128),
    Float(f64),
}

impl Number {
    fn compare(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Int(left), Self::Int(right)) => Some(left.cmp(&right)),
            (Self::Float(left), Self::Float(right)) => left.partial_cmp(&right),
            (Self::Int(left), Self::Float(right)) => compare_int_float(left, right),
            (Self::Float(left), Self::Int(right)) => {
                compare_int_float(right, left).map(Ordering::reverse)
            }
        }
    }
}

fn compare_int_float(integer: i128, float: f64) -> Option<Ordering> {
    const BOUND: f64 = 1.7e38;
    if float.is_nan() {
        return None;
    }
    if float.fract() == 0.0 && float.abs() < BOUND {
        return Some(integer.cmp(&(float as i128)));
    }
    (integer as f64).partial_cmp(&float)
}

fn float_repr(number: f64) -> String {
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

fn string_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if other == quote => {
                out.push('\\');
                out.push(other);
            }
            other if u32::from(other) < 0x20 || u32::from(other) == 0x7f => {
                let _ = write!(out, "\\x{:02x}", u32::from(other));
            }
            other => out.push(other),
        }
    }
    out.push(quote);
    out
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            other => {
                let mut units = [0_u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

pub fn parse(bytes: &[u8]) -> Result<Value, JsonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| JsonError::NotUtf8)?;
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
    };
    parser.skip_space();
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.at != parser.bytes.len() {
        return Err(JsonError::Unexpected("extra data", parser.at));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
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

    fn fail<T>(&self, what: &'static str) -> Result<T, JsonError> {
        Err(JsonError::Unexpected(what, self.at))
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        if self.eat("-Infinity") {
            return Ok(Value::Float(f64::NEG_INFINITY));
        }
        match self.peek() {
            Some(b'"') => self.string().map(Value::Str),
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ if self.eat("null") => Ok(Value::Null),
            _ if self.eat("true") => Ok(Value::Bool(true)),
            _ if self.eat("false") => Ok(Value::Bool(false)),
            _ if self.eat("NaN") => Ok(Value::Float(f64::NAN)),
            _ if self.eat("Infinity") => Ok(Value::Float(f64::INFINITY)),
            _ => self.fail("no value"),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > MAX_NESTING {
            return Err(JsonError::TooDeep);
        }
        self.at += 1;
        let mut entries = Vec::new();
        self.skip_space();
        if self.eat("}") {
            return Ok(Value::Object(entries));
        }
        loop {
            if self.peek() != Some(b'"') {
                return self.fail("no property name");
            }
            let key = self.string()?;
            self.skip_space();
            if !self.eat(":") {
                return self.fail("no ':' delimiter");
            }
            self.skip_space();
            let value = self.value(depth)?;
            Value::insert(&mut entries, &key, value);
            self.skip_space();
            if self.eat("}") {
                return Ok(Value::Object(entries));
            }
            if !self.eat(",") {
                return self.fail("no ',' delimiter");
            }
            self.skip_space();
        }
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
                return self.fail("no ',' delimiter");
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
        if !self.eat("0") && self.digits() == 0 {
            return self.fail("no value");
        }
        let mut integral = true;
        let fraction = self.at;
        if self.eat(".") && self.digits() == 0 {
            self.at = fraction;
        } else if self.at != fraction {
            integral = false;
        }
        let exponent = self.at;
        if self.eat("e") || self.eat("E") {
            if !self.eat("-") {
                self.eat("+");
            }
            if self.digits() == 0 {
                self.at = exponent;
            } else {
                integral = false;
            }
        }
        let text = self
            .bytes
            .get(start..self.at)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("");
        if integral {
            text.parse()
                .map(Value::Int)
                .map_err(|_| JsonError::IntegerTooLarge)
        } else {
            text.parse()
                .map(Value::Float)
                .map_err(|_| JsonError::Unexpected("no number", start))
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let Some(digits) = digits else {
            return self.fail("an invalid \\uXXXX escape");
        };
        self.at += 4;
        u32::from_str_radix(digits, 16).map_err(|_| JsonError::Unexpected("no escape", self.at))
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            while let Some(byte) = self.peek() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                self.at += 1;
            }
            let run = self
                .bytes
                .get(start..self.at)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .unwrap_or("");
            out.push_str(run);
            match self.peek() {
                None => return self.fail("an unterminated string"),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    self.escape(&mut out)?;
                }
                Some(_) => return self.fail("an invalid control character"),
            }
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<(), JsonError> {
        let Some(byte) = self.peek() else {
            return self.fail("an unterminated string");
        };
        self.at += 1;
        let character = match byte {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.unicode(out),
            _ => return self.fail("an invalid escape"),
        };
        out.push(character);
        Ok(())
    }

    fn unicode(&mut self, out: &mut String) -> Result<(), JsonError> {
        let start = self.at;
        let unit = self.hex4()?;
        let point = if (0xd800..0xdc00).contains(&unit) && self.eat("\\u") {
            let low = self.hex4()?;
            if !(0xdc00..0xe000).contains(&low) {
                return Err(JsonError::LoneSurrogate(start));
            }
            0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00)
        } else {
            unit
        };
        let character = char::from_u32(point).ok_or(JsonError::LoneSurrogate(start))?;
        out.push(character);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Style, Value, float_repr, parse};

    fn spaced(text: &str) -> String {
        parse(text.as_bytes())
            .unwrap()
            .dump(Style::Spaced, true)
            .unwrap()
    }

    #[test]
    fn floats_print_as_python_repr_prints_them() {
        let cases = [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (100.0, "100.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.25e16, "1.25e+16"),
            (1e300, "1e+300"),
            (5e-324, "5e-324"),
            (123_456.789, "123456.789"),
            (-2.5, "-2.5"),
        ];
        for (number, shown) in cases {
            assert_eq!(float_repr(number), shown, "{number}");
        }
    }

    #[test]
    fn dumps_keep_the_order_and_spacing_of_python_json() {
        assert_eq!(
            spaced(r#"{"b": [1, 2.50, true, null], "a": {"z": "\u00e9\ud83d\ude00\n\u007f"}}"#),
            r#"{"b": [1, 2.5, true, null], "a": {"z": "\u00e9\ud83d\ude00\n\u007f"}}"#
        );
        assert_eq!(spaced(r#"{"a": 1, "b": 2, "a": 3}"#), r#"{"a": 3, "b": 2}"#);
        assert_eq!(
            spaced("[NaN, Infinity, -Infinity, -0, 1E2]"),
            "[NaN, Infinity, -Infinity, 0, 100.0]"
        );
    }

    #[test]
    fn a_compact_dump_refuses_what_is_not_finite() {
        let value = parse(b"[Infinity]").unwrap();
        assert!(value.dump(Style::Compact, false).is_err());
        assert_eq!(
            parse(br#"{"a": [1, {"b": null}]}"#)
                .unwrap()
                .dump(Style::Compact, false)
                .unwrap(),
            r#"{"a":[1,{"b":null}]}"#
        );
    }

    #[test]
    fn what_python_json_refuses_is_refused() {
        for text in [
            "",
            "01",
            "[1,]",
            "{\"a\":1,}",
            "{'a':1}",
            "\"\u{1}\"",
            "\"\\x\"",
            "[1] 2",
            "tru",
            "1.",
            "-",
            "\"\\ud800\"",
        ] {
            assert!(parse(text.as_bytes()).is_err(), "{text:?}");
        }
        assert!(parse(&b"[".repeat(2000)).is_err());
    }

    #[test]
    fn numbers_compare_as_python_compares_them() {
        let one = Value::Int(1);
        assert!(one.equals(&Value::Float(1.0)));
        assert!(one.equals(&Value::Bool(true)));
        assert!(!one.equals(&Value::text("1")));
        assert!(!Value::Float(f64::NAN).equals(&Value::Float(f64::NAN)));
        assert!(
            parse(br#"{"a": [1, 2], "b": null}"#)
                .unwrap()
                .equals(&parse(br#"{"b": null, "a": [1.0, 2]}"#).unwrap())
        );
        assert_eq!(Value::Int(2).exceeds(&Value::Float(1.5)), Some(true));
        assert_eq!(Value::Int(2).exceeds(&Value::text("1")), None);
    }

    #[test]
    fn values_show_as_python_str_shows_them() {
        assert_eq!(Value::Int(2).shown(), "2");
        assert_eq!(Value::Float(2.0).shown(), "2.0");
        assert_eq!(Value::text("get_url").shown(), "get_url");
        assert_eq!(Value::Null.shown(), "None");
        assert_eq!(Value::Bool(true).shown(), "True");
        assert_eq!(
            parse(br#"{"a": ["it's", 1]}"#).unwrap().shown(),
            r#"{'a': ["it's", 1]}"#
        );
    }
}
