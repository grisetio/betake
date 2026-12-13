use std::collections::HashMap;
use std::fmt;
use std::mem;
use std::slice;

use thiserror::Error;

pub const INTEGER_DIGIT_LIMIT: usize = 4300;

const REPLACEMENT: char = '\u{fffd}';

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the text is not JSON")]
pub struct JsonError;

#[derive(Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Json>),
    Object(Object),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Number(Repr);

#[derive(Clone, Debug, PartialEq)]
enum Repr {
    Integer(i64),
    Big(String),
    Float(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Finite(f64);

#[derive(Clone, Default, PartialEq)]
pub struct Object {
    entries: Vec<(String, Json)>,
}

impl Number {
    pub fn from_f64(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(Repr::Float(value)))
    }

    pub fn is_integer(&self) -> bool {
        match self.0 {
            Repr::Integer(_) | Repr::Big(_) => true,
            Repr::Float(_) => false,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.0 {
            Repr::Integer(value) => Some(value),
            Repr::Big(_) | Repr::Float(_) => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match &self.0 {
            Repr::Integer(value) => u64::try_from(*value).ok(),
            Repr::Big(digits) => digits.parse().ok(),
            Repr::Float(_) => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match &self.0 {
            Repr::Integer(value) => Some(*value as f64),
            Repr::Big(digits) => digits.parse().ok().filter(|value: &f64| value.is_finite()),
            Repr::Float(value) => Some(*value),
        }
    }

    pub fn is_positive(&self) -> bool {
        match &self.0 {
            Repr::Integer(value) => *value > 0,
            Repr::Big(digits) => !digits.starts_with('-'),
            Repr::Float(value) => *value > 0.0,
        }
    }

    pub fn is_zero(&self) -> bool {
        match self.0 {
            Repr::Integer(value) => value == 0,
            Repr::Big(_) => false,
            Repr::Float(value) => value == 0.0,
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Repr::Integer(value) => write!(formatter, "{value}"),
            Repr::Big(digits) => formatter.write_str(digits),
            Repr::Float(value) => write!(formatter, "{value:?}"),
        }
    }
}

impl From<i64> for Number {
    fn from(value: i64) -> Self {
        Self(Repr::Integer(value))
    }
}

impl From<u64> for Number {
    fn from(value: u64) -> Self {
        match i64::try_from(value) {
            Ok(value) => Self(Repr::Integer(value)),
            Err(_) => Self(Repr::Big(value.to_string())),
        }
    }
}

impl From<u32> for Number {
    fn from(value: u32) -> Self {
        Self(Repr::Integer(i64::from(value)))
    }
}

impl From<Finite> for Number {
    fn from(value: Finite) -> Self {
        Self(Repr::Float(value.0))
    }
}

impl Finite {
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(value))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

impl Object {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_entries(entries: Vec<(String, Json)>) -> Self {
        let mut places: HashMap<&str, usize> = HashMap::with_capacity(entries.len());
        let mut place_of = Vec::with_capacity(entries.len());
        for (key, _) in &entries {
            let free = places.len();
            place_of.push(*places.entry(key.as_str()).or_insert(free));
        }
        let distinct = places.len();
        if distinct == entries.len() {
            return Self { entries };
        }
        let mut kept: Vec<Option<(String, Json)>> = Vec::new();
        kept.resize_with(distinct, || None);
        for ((key, value), place) in entries.into_iter().zip(place_of) {
            match kept.get_mut(place) {
                Some(Some(first)) => first.1 = value,
                Some(empty @ None) => *empty = Some((key, value)),
                None => {}
            }
        }
        Self {
            entries: kept.into_iter().flatten().collect(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.entries
            .iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Json::as_str)
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<Json>) {
        let key = key.into();
        let value = value.into();
        match self.entries.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key, value)),
        }
    }

    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Json>) -> Self {
        self.set(key, value);
        self
    }

    #[must_use]
    pub fn with_some(self, key: &str, value: Option<impl Into<Json>>) -> Self {
        match value {
            Some(value) => self.with(key, value),
            None => self,
        }
    }

    pub fn take(&mut self, key: &str) -> Option<Json> {
        let place = self.entries.iter().position(|(name, _)| name == key)?;
        Some(self.entries.remove(place).1)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Json)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        let mut separated = true;
        text.push('{');
        for (key, value) in &self.entries {
            if !mem::take(&mut separated) {
                text.push(',');
            }
            write_string(key, &mut text);
            text.push(':');
            write(value, &mut text);
        }
        text.push('}');
        text
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_text())
    }
}

impl Json {
    pub fn parse(text: &str) -> Result<Self, JsonError> {
        Parser { text, at: 0 }.document()
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Null | Self::Number(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => {
                None
            }
        }
    }

    pub fn as_number(&self) -> Option<&Number> {
        match self {
            Self::Number(value) => Some(value),
            Self::Null | Self::Bool(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.as_number().and_then(Number::as_i64)
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_number().and_then(Number::as_u64)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(items) => Some(items),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Self::Object(object) => Some(object),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    pub fn into_string(mut self) -> Option<String> {
        match &mut self {
            Self::String(text) => Some(mem::take(text)),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    pub fn into_object(mut self) -> Option<Object> {
        match &mut self {
            Self::Object(object) => Some(mem::take(object)),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Number(value) => !value.is_zero(),
            Self::String(value) => !value.is_empty(),
            Self::Array(items) => !items.is_empty(),
            Self::Object(object) => !object.is_empty(),
        }
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        write(self, &mut text);
        text
    }
}

impl fmt::Debug for Json {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_text())
    }
}

impl Clone for Json {
    fn clone(&self) -> Self {
        let mut builder = Builder::default();
        walk(self, |step| match step {
            Step::Null => builder.value(Self::Null),
            Step::Bool(value) => builder.value(Self::Bool(value)),
            Step::Number(value) => builder.value(Self::Number(value.clone())),
            Step::String(value) => builder.value(Self::String(value.to_owned())),
            Step::OpenArray => builder.open(Open::Array(Vec::new())),
            Step::OpenObject => builder.open(Open::Object(Vec::new(), None)),
            Step::Key(key) => builder.key(key.to_owned()),
            Step::CloseArray | Step::CloseObject => builder.close(),
        });
        builder.done.unwrap_or_default()
    }
}

impl PartialEq for Json {
    fn eq(&self, other: &Self) -> bool {
        let mut pairs = vec![(self, other)];
        while let Some(pair) = pairs.pop() {
            match pair {
                (Self::Null, Self::Null) => {}
                (Self::Bool(left), Self::Bool(right)) if left == right => {}
                (Self::Number(left), Self::Number(right)) if left == right => {}
                (Self::String(left), Self::String(right)) if left == right => {}
                (Self::Array(left), Self::Array(right)) if left.len() == right.len() => {
                    pairs.extend(left.iter().zip(right));
                }
                (Self::Object(left), Self::Object(right)) if left.len() == right.len() => {
                    for ((left_key, left), (right_key, right)) in
                        left.entries.iter().zip(&right.entries)
                    {
                        if left_key != right_key {
                            return false;
                        }
                        pairs.push((left, right));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

enum Children {
    Array(std::vec::IntoIter<Json>),
    Object(std::vec::IntoIter<(String, Json)>),
}

impl Drop for Json {
    fn drop(&mut self) {
        let mut stack = Vec::new();
        push_children(self, &mut stack);
        while let Some(top) = stack.last_mut() {
            let next = match top {
                Children::Array(items) => items.next(),
                Children::Object(entries) => entries.next().map(|(_, value)| value),
            };
            match next {
                Some(mut value) => push_children(&mut value, &mut stack),
                None => {
                    stack.pop();
                }
            }
        }
    }
}

fn push_children(value: &mut Json, stack: &mut Vec<Children>) {
    match value {
        Json::Array(items) if !items.is_empty() => {
            stack.push(Children::Array(mem::take(items).into_iter()));
        }
        Json::Object(object) if !object.entries.is_empty() => {
            stack.push(Children::Object(mem::take(&mut object.entries).into_iter()));
        }
        Json::Array(_)
        | Json::Object(_)
        | Json::Null
        | Json::Bool(_)
        | Json::Number(_)
        | Json::String(_) => {}
    }
}

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<Number> for Json {
    fn from(value: Number) -> Self {
        Self::Number(value)
    }
}

impl From<i64> for Json {
    fn from(value: i64) -> Self {
        Self::Number(value.into())
    }
}

impl From<u64> for Json {
    fn from(value: u64) -> Self {
        Self::Number(value.into())
    }
}

impl From<u32> for Json {
    fn from(value: u32) -> Self {
        Self::Number(value.into())
    }
}

impl From<Finite> for Json {
    fn from(value: Finite) -> Self {
        Self::Number(value.into())
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<&String> for Json {
    fn from(value: &String) -> Self {
        Self::String(value.clone())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<Object> for Json {
    fn from(value: Object) -> Self {
        Self::Object(value)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(items: Vec<T>) -> Self {
        Self::Array(items.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

enum Step<'a> {
    Null,
    Bool(bool),
    Number(&'a Number),
    String(&'a str),
    OpenArray,
    OpenObject,
    Key(&'a str),
    CloseArray,
    CloseObject,
}

enum Walked<'a> {
    Array(slice::Iter<'a, Json>),
    Object(slice::Iter<'a, (String, Json)>),
}

fn walk<'a>(root: &'a Json, mut visit: impl FnMut(Step<'a>)) {
    let mut open: Vec<Walked<'a>> = Vec::new();
    let mut next = Some(root);
    loop {
        if let Some(value) = next.take() {
            match value {
                Json::Null => visit(Step::Null),
                Json::Bool(value) => visit(Step::Bool(*value)),
                Json::Number(value) => visit(Step::Number(value)),
                Json::String(value) => visit(Step::String(value)),
                Json::Array(items) => {
                    visit(Step::OpenArray);
                    open.push(Walked::Array(items.iter()));
                }
                Json::Object(object) => {
                    visit(Step::OpenObject);
                    open.push(Walked::Object(object.entries.iter()));
                }
            }
        }
        match open.last_mut() {
            None => return,
            Some(Walked::Array(items)) => match items.next() {
                Some(item) => next = Some(item),
                None => {
                    open.pop();
                    visit(Step::CloseArray);
                }
            },
            Some(Walked::Object(entries)) => match entries.next() {
                Some((key, value)) => {
                    visit(Step::Key(key));
                    next = Some(value);
                }
                None => {
                    open.pop();
                    visit(Step::CloseObject);
                }
            },
        }
    }
}

fn write(value: &Json, text: &mut String) {
    let mut separated = true;
    walk(value, |step| {
        let closes = matches!(step, Step::CloseArray | Step::CloseObject);
        if !mem::replace(&mut separated, false) && !closes {
            text.push(',');
        }
        match step {
            Step::Null => text.push_str("null"),
            Step::Bool(true) => text.push_str("true"),
            Step::Bool(false) => text.push_str("false"),
            Step::Number(value) => text.push_str(&value.to_string()),
            Step::String(value) => write_string(value, text),
            Step::OpenArray => {
                text.push('[');
                separated = true;
            }
            Step::OpenObject => {
                text.push('{');
                separated = true;
            }
            Step::Key(key) => {
                write_string(key, text);
                text.push(':');
                separated = true;
            }
            Step::CloseArray => text.push(']'),
            Step::CloseObject => text.push('}'),
        }
    });
}

fn write_string(value: &str, text: &mut String) {
    text.push('"');
    for character in value.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\u{0}'..='\u{1f}' => text.push_str(&format!("\\u{:04x}", u32::from(character))),
            _ => text.push(character),
        }
    }
    text.push('"');
}

enum Open {
    Array(Vec<Json>),
    Object(Vec<(String, Json)>, Option<String>),
}

#[derive(Default)]
struct Builder {
    open: Vec<Open>,
    done: Option<Json>,
}

impl Builder {
    fn value(&mut self, value: Json) {
        match self.open.last_mut() {
            None => self.done = Some(value),
            Some(Open::Array(items)) => items.push(value),
            Some(Open::Object(entries, key)) => {
                if let Some(key) = key.take() {
                    entries.push((key, value));
                }
            }
        }
    }

    fn open(&mut self, container: Open) {
        self.open.push(container);
    }

    fn key(&mut self, key: String) {
        if let Some(Open::Object(_, pending)) = self.open.last_mut() {
            *pending = Some(key);
        }
    }

    fn close(&mut self) {
        match self.open.pop() {
            Some(Open::Array(items)) => self.value(Json::Array(items)),
            Some(Open::Object(entries, _)) => {
                self.value(Json::Object(Object::from_entries(entries)));
            }
            None => {}
        }
    }

    fn in_object(&self) -> Option<bool> {
        self.open
            .last()
            .map(|container| matches!(container, Open::Object(..)))
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn document(mut self) -> Result<Json, JsonError> {
        let mut builder = Builder::default();
        loop {
            self.skip_whitespace();
            match self.peek() {
                Some(b'[') => {
                    self.at += 1;
                    builder.open(Open::Array(Vec::new()));
                    self.skip_whitespace();
                    if !self.eat(b']') {
                        continue;
                    }
                    builder.close();
                }
                Some(b'{') => {
                    self.at += 1;
                    builder.open(Open::Object(Vec::new(), None));
                    self.skip_whitespace();
                    if !self.eat(b'}') {
                        builder.key(self.key()?);
                        continue;
                    }
                    builder.close();
                }
                Some(b'"') => builder.value(Json::String(self.string()?)),
                Some(b'-' | b'0'..=b'9') => builder.value(Json::Number(self.number()?)),
                Some(b't') => builder.value(self.literal("true", Json::Bool(true))?),
                Some(b'f') => builder.value(self.literal("false", Json::Bool(false))?),
                Some(b'n') => builder.value(self.literal("null", Json::Null)?),
                Some(_) | None => return Err(JsonError),
            }
            loop {
                self.skip_whitespace();
                let Some(in_object) = builder.in_object() else {
                    return match self.peek() {
                        None => builder.done.ok_or(JsonError),
                        Some(_) => Err(JsonError),
                    };
                };
                if self.eat(b',') {
                    if in_object {
                        self.skip_whitespace();
                        builder.key(self.key()?);
                    }
                    break;
                }
                if !self.eat(if in_object { b'}' } else { b']' }) {
                    return Err(JsonError);
                }
                builder.close();
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn rest(&self) -> &[u8] {
        self.text.as_bytes().get(self.at..).unwrap_or_default()
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, JsonError> {
        if !self.rest().starts_with(word.as_bytes()) {
            return Err(JsonError);
        }
        self.at += word.len();
        Ok(value)
    }

    fn key(&mut self) -> Result<String, JsonError> {
        let key = self.string()?;
        self.skip_whitespace();
        if self.eat(b':') {
            Ok(key)
        } else {
            Err(JsonError)
        }
    }

    fn string(&mut self) -> Result<String, JsonError> {
        if !self.eat(b'"') {
            return Err(JsonError);
        }
        let mut value = String::new();
        loop {
            let start = self.at;
            while self
                .peek()
                .is_some_and(|byte| byte != b'"' && byte != b'\\' && byte >= 0x20)
            {
                self.at += 1;
            }
            value.push_str(self.text.get(start..self.at).ok_or(JsonError)?);
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(value);
                }
                Some(b'\\') => {
                    self.at += 1;
                    value.push(self.escape()?);
                }
                Some(_) | None => return Err(JsonError),
            }
        }
    }

    fn escape(&mut self) -> Result<char, JsonError> {
        let escaped = self.peek().ok_or(JsonError)?;
        self.at += 1;
        match escaped {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{8}'),
            b'f' => Ok('\u{c}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.code_point(),
            _ => Err(JsonError),
        }
    }

    fn code_unit(&mut self) -> Result<u32, JsonError> {
        let digits = self.rest().get(..4).ok_or(JsonError)?;
        let mut unit = 0;
        for digit in digits {
            unit = unit * 16 + char::from(*digit).to_digit(16).ok_or(JsonError)?;
        }
        self.at += 4;
        Ok(unit)
    }

    fn code_point(&mut self) -> Result<char, JsonError> {
        let unit = self.code_unit()?;
        if (0xd800..0xdc00).contains(&unit) && self.rest().starts_with(b"\\u") {
            let resume = self.at;
            self.at += 2;
            let low = self.code_unit()?;
            if (0xdc00..0xe000).contains(&low) {
                let joined = 0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                return Ok(char::from_u32(joined).unwrap_or(REPLACEMENT));
            }
            self.at = resume;
        }
        Ok(char::from_u32(unit).unwrap_or(REPLACEMENT))
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Number, JsonError> {
        let start = self.at;
        let negative = self.eat(b'-');
        if !self.eat(b'0') && self.digits() == 0 {
            return Err(JsonError);
        }
        let mut float = false;
        if self.eat(b'.') {
            if self.digits() == 0 {
                return Err(JsonError);
            }
            float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return Err(JsonError);
            }
            float = true;
        }
        let text = self.text.get(start..self.at).ok_or(JsonError)?;
        if float {
            return text
                .parse()
                .ok()
                .and_then(Number::from_f64)
                .ok_or(JsonError);
        }
        if let Ok(value) = text.parse() {
            return Ok(Number(Repr::Integer(value)));
        }
        if text.len() - usize::from(negative) > INTEGER_DIGIT_LIMIT {
            return Err(JsonError);
        }
        Ok(Number(Repr::Big(text.to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_written_compactly_in_key_order_with_every_control_escaped() {
        let value = Json::parse(
            "{ \"z\" : [1, -2.5, 1e21, 1e-7, true, null], \"a\" : \"\\u0000\\u001f\\\"\\\\\\n\u{7f}é\" }",
        )
        .unwrap();

        assert_eq!(
            "{\"z\":[1,-2.5,1e21,1e-7,true,null],\"a\":\"\\u0000\\u001f\\\"\\\\\\n\u{7f}é\"}",
            value.to_text()
        );
        assert_eq!(Ok(&value), Json::parse(&value.to_text()).as_ref());
        assert_eq!(value.to_text(), format!("{value:?}"));
    }

    #[test]
    fn a_repeated_key_keeps_its_first_place_and_last_value() {
        let object = Object::from_entries(vec![
            ("a".to_owned(), 1_u64.into()),
            ("b".to_owned(), 2_u64.into()),
            ("a".to_owned(), 3_u64.into()),
        ]);

        assert_eq!(r#"{"a":3,"b":2}"#, object.to_text());
        assert_eq!(
            r#"{"a":3,"b":4,"c":5}"#,
            object.with("b", 4_u64).with("c", 5_u64).to_text()
        );
    }

    #[test]
    fn numbers_keep_their_kind_and_no_number_is_infinite() {
        assert_eq!(None, Number::from_f64(f64::NAN));
        assert_eq!(None, Number::from_f64(f64::INFINITY));
        assert_eq!(None, Finite::new(f64::NEG_INFINITY));
        assert_eq!(Err(JsonError), Json::parse("1e400"));
        let past = Number::from(u64::MAX);
        assert_eq!(Some(u64::MAX), past.as_u64());
        assert_eq!(None, past.as_i64());
        assert_eq!("18446744073709551615", past.to_string());
        let whole = Json::parse("1.0").unwrap();
        assert_eq!(None, whole.as_u64());
        assert_eq!(Some(1.0), whole.as_number().and_then(Number::as_f64));
        let negative_zero = Json::parse("-0.0").unwrap();
        let negative_zero = negative_zero.as_number().and_then(Number::as_f64);
        assert_eq!(Some(true), negative_zero.map(f64::is_sign_negative));
        assert_eq!(Some(0), Json::parse("-0").unwrap().as_i64());
    }

    #[test]
    fn truth_follows_python() {
        for (text, truthy) in [
            ("null", false),
            ("false", false),
            ("true", true),
            ("0", false),
            ("0.0", false),
            ("-0.0", false),
            ("2", true),
            ("\"\"", false),
            ("\"no\"", true),
            ("[]", false),
            ("[0]", true),
            ("{}", false),
            ("{\"a\":null}", true),
        ] {
            assert_eq!(truthy, Json::parse(text).unwrap().is_truthy(), "{text}");
        }
    }
}
