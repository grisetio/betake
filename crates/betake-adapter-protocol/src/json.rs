use alloc::string::String;
use alloc::vec::Vec;

use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value};

use crate::error::{Violation, invalid};
use crate::wire::{AttachmentsIn, AttachmentsOut, Shape, Wire, string_value};

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(FiniteF64),
    String(String),
    Array(Vec<Json>),
    Object(JsonObject),
}

#[derive(Debug, Clone, Default)]
pub struct JsonObject(Vec<(String, Json)>);

impl JsonObject {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: impl Into<String>, value: Json) -> Option<Json> {
        let key = key.into();
        match self.0.iter_mut().find(|(name, _)| *name == key) {
            Some((_, existing)) => Some(core::mem::replace(existing, value)),
            None => {
                self.0.push((key, value));
                None
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.0
            .iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Json)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl PartialEq for JsonObject {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .all(|(name, value)| other.get(name) == Some(value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("an integer is beyond 64 bits")]
pub struct IntegerBeyond64Bits;

impl Json {
    pub fn from_page(value: &Value) -> Result<Self, IntegerBeyond64Bits> {
        Self::convert(
            value,
            &mut |text: &JsonString| Ok(String::from_utf16_lossy(text.units())),
            &mut |integer: &Integer| integer.as_i64().ok_or(IntegerBeyond64Bits),
            false,
        )
    }

    fn convert<E>(
        value: &Value,
        text: &mut impl FnMut(&JsonString) -> Result<String, E>,
        int: &mut impl FnMut(&Integer) -> Result<i64, E>,
        unique_keys: bool,
    ) -> Result<Self, E> {
        let mut root = match Open::enter(value, text, int)? {
            Step::Done(json) => return Ok(json),
            Step::Open(open) => open,
        };
        let mut stack: Vec<Open<'_>> = Vec::new();
        loop {
            let top = stack.last_mut().unwrap_or(&mut root);
            let next = match top {
                Open::Array(_, rest) => rest.next(),
                Open::Object(_, rest, key) => match rest.next() {
                    Some((name, item)) => {
                        *key = text(name)?;
                        Some(item)
                    }
                    None => None,
                },
            };
            match next {
                Some(item) => match Open::enter(item, text, int)? {
                    Step::Done(json) => top.push(json, unique_keys),
                    Step::Open(open) => stack.push(open),
                },
                None => match stack.pop() {
                    Some(done) => stack
                        .last_mut()
                        .unwrap_or(&mut root)
                        .push(done.close(), unique_keys),
                    None => return Ok(root.close()),
                },
            }
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(flag) => Value::Bool(*flag),
            Self::Int(int) => Value::Integer(Integer::from(*int)),
            Self::Float(float) => Value::Float(*float),
            Self::String(string) => string_value(string),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(object) => {
                let mut converted = Object::new();
                for (key, item) in object.iter() {
                    converted.insert(key, item.to_value());
                }
                Value::Object(converted)
            }
        }
    }
}

enum Step<'a> {
    Done(Json),
    Open(Open<'a>),
}

enum Open<'a> {
    Array(Vec<Json>, core::slice::Iter<'a, Value>),
    Object(
        JsonObject,
        alloc::vec::IntoIter<(&'a JsonString, &'a Value)>,
        String,
    ),
}

impl<'a> Open<'a> {
    fn enter<E>(
        value: &'a Value,
        text: &mut impl FnMut(&JsonString) -> Result<String, E>,
        int: &mut impl FnMut(&Integer) -> Result<i64, E>,
    ) -> Result<Step<'a>, E> {
        Ok(match value {
            Value::Null => Step::Done(Json::Null),
            Value::Bool(flag) => Step::Done(Json::Bool(*flag)),
            Value::Integer(integer) => Step::Done(Json::Int(int(integer)?)),
            Value::Float(float) => Step::Done(Json::Float(*float)),
            Value::String(string) => Step::Done(Json::String(text(string)?)),
            Value::Array(items) => {
                Step::Open(Self::Array(Vec::with_capacity(items.len()), items.iter()))
            }
            Value::Object(object) => Step::Open(Self::Object(
                JsonObject(Vec::with_capacity(object.len())),
                object.iter().collect::<Vec<_>>().into_iter(),
                String::new(),
            )),
        })
    }

    fn push(&mut self, json: Json, unique_keys: bool) {
        match self {
            Self::Array(items, _) => items.push(json),
            Self::Object(object, _, key) if unique_keys => {
                object.0.push((core::mem::take(key), json))
            }
            Self::Object(object, _, key) => {
                object.insert(core::mem::take(key), json);
            }
        }
    }

    fn close(self) -> Json {
        match self {
            Self::Array(items, _) => Json::Array(items),
            Self::Object(object, _, _) => Json::Object(object),
        }
    }
}

impl Wire for Json {
    fn shape() -> Shape {
        Shape::Named("json")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        self.to_value()
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        Self::convert(
            value,
            &mut |string: &JsonString| {
                string
                    .to_utf8()
                    .ok_or_else(|| invalid("a string holds a lone surrogate"))
            },
            &mut |int: &Integer| {
                int.as_i64()
                    .ok_or_else(|| invalid("an integer is beyond 64 bits"))
            },
            true,
        )
    }
}
