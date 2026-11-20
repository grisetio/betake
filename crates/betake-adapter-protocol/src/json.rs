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
        )
    }

    fn convert<E>(
        value: &Value,
        text: &mut impl FnMut(&JsonString) -> Result<String, E>,
        int: &mut impl FnMut(&Integer) -> Result<i64, E>,
    ) -> Result<Self, E> {
        Ok(match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Integer(integer) => Self::Int(int(integer)?),
            Value::Float(float) => Self::Float(*float),
            Value::String(string) => Self::String(text(string)?),
            Value::Array(items) => Self::Array(
                items
                    .iter()
                    .map(|item| Self::convert(item, text, int))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(object) => {
                let mut converted = JsonObject::new();
                for (key, item) in object.iter() {
                    converted.insert(text(key)?, Self::convert(item, text, int)?);
                }
                Self::Object(converted)
            }
        })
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
        )
    }
}
