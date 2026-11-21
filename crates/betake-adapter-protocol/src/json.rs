use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::ops::{Deref, DerefMut};

use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value};

use crate::error::{Violation, invalid};
use crate::wire::{AttachmentsIn, AttachmentsOut, Shape, Wire, string_value};

pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(FiniteF64),
    String(String),
    Array(JsonArray),
    Object(JsonObject),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsonArray(Vec<Json>);

impl JsonArray {
    pub fn new() -> Self {
        Self::default()
    }
}

impl From<Vec<Json>> for JsonArray {
    fn from(items: Vec<Json>) -> Self {
        Self(items)
    }
}

impl FromIterator<Json> for JsonArray {
    fn from_iter<I: IntoIterator<Item = Json>>(items: I) -> Self {
        Self(items.into_iter().collect())
    }
}

impl Deref for JsonArray {
    type Target = Vec<Json>;

    fn deref(&self) -> &Vec<Json> {
        &self.0
    }
}

impl DerefMut for JsonArray {
    fn deref_mut(&mut self) -> &mut Vec<Json> {
        &mut self.0
    }
}

impl Drop for JsonArray {
    fn drop(&mut self) {
        discard(core::mem::take(&mut self.0));
    }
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

impl Drop for JsonObject {
    fn drop(&mut self) {
        if self.0.iter().any(|(_, value)| value.is_container()) {
            discard(self.0.drain(..).map(|(_, value)| value).collect());
        }
    }
}

fn discard(mut pending: Vec<Json>) {
    while let Some(json) = pending.pop() {
        match json {
            Json::Array(mut items) => pending.append(&mut items.0),
            Json::Object(mut object) => pending.extend(object.0.drain(..).map(|(_, value)| value)),
            Json::Null | Json::Bool(_) | Json::Int(_) | Json::Float(_) | Json::String(_) => {}
        }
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
        self.fold(
            |scalar| match scalar {
                Scalar::Null => Value::Null,
                Scalar::Bool(flag) => Value::Bool(flag),
                Scalar::Int(int) => Value::Integer(Integer::from(int)),
                Scalar::Float(float) => Value::Float(float),
                Scalar::String(string) => string_value(string),
            },
            Value::Array,
            |pairs| {
                let mut converted = Object::new();
                for (key, item) in pairs {
                    converted.insert(key, item);
                }
                Value::Object(converted)
            },
        )
    }

    fn is_container(&self) -> bool {
        matches!(self, Self::Array(_) | Self::Object(_))
    }

    fn fold<'a, T>(
        &'a self,
        leaf: impl Fn(Scalar<'a>) -> T,
        array: impl Fn(Vec<T>) -> T,
        object: impl Fn(Vec<(&'a str, T)>) -> T,
    ) -> T {
        let close = |partial: Partial<'a, T>| match partial {
            Partial::Array(items, _) => array(items),
            Partial::Object(pairs, _, _) => object(pairs),
        };
        let mut root = match Partial::enter(self) {
            Node::Leaf(scalar) => return leaf(scalar),
            Node::Open(open) => open,
        };
        let mut stack: Vec<Partial<'a, T>> = Vec::new();
        loop {
            let top = stack.last_mut().unwrap_or(&mut root);
            match top.next() {
                Some(item) => match Partial::enter(item) {
                    Node::Leaf(scalar) => top.push(leaf(scalar)),
                    Node::Open(open) => stack.push(open),
                },
                None => match stack.pop() {
                    Some(done) => {
                        let built = close(done);
                        stack.last_mut().unwrap_or(&mut root).push(built);
                    }
                    None => return close(root),
                },
            }
        }
    }
}

impl Clone for Json {
    fn clone(&self) -> Self {
        self.fold(
            |scalar| match scalar {
                Scalar::Null => Self::Null,
                Scalar::Bool(flag) => Self::Bool(flag),
                Scalar::Int(int) => Self::Int(int),
                Scalar::Float(float) => Self::Float(float),
                Scalar::String(string) => Self::String(String::from(string)),
            },
            |items| Self::Array(JsonArray(items)),
            |pairs| {
                Self::Object(JsonObject(
                    pairs
                        .into_iter()
                        .map(|(key, item)| (String::from(key), item))
                        .collect(),
                ))
            },
        )
    }
}

impl PartialEq for Json {
    fn eq(&self, other: &Self) -> bool {
        let mut pending = alloc::vec![(self, other)];
        while let Some(pair) = pending.pop() {
            match pair {
                (Self::Array(left), Self::Array(right)) if left.len() == right.len() => {
                    pending.extend(left.iter().zip(right.iter()));
                }
                (Self::Object(left), Self::Object(right)) if left.len() == right.len() => {
                    for (name, value) in left.iter() {
                        match right.get(name) {
                            Some(matching) => pending.push((value, matching)),
                            None => return false,
                        }
                    }
                }
                (Self::Null, Self::Null) => {}
                (Self::Bool(left), Self::Bool(right)) if left == right => {}
                (Self::Int(left), Self::Int(right)) if left == right => {}
                (Self::Float(left), Self::Float(right)) if left == right => {}
                (Self::String(left), Self::String(right)) if left == right => {}
                _ => return false,
            }
        }
        true
    }
}

impl fmt::Debug for Json {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut stack: Vec<Shown<'_>> = Vec::new();
        let mut current = self;
        loop {
            match current {
                Self::Null => out.write_str("null")?,
                Self::Bool(flag) => write!(out, "{flag}")?,
                Self::Int(int) => write!(out, "{int}")?,
                Self::Float(float) => write!(out, "{:?}", float.get())?,
                Self::String(string) => write!(out, "{string:?}")?,
                Self::Array(items) => {
                    out.write_str("[")?;
                    stack.push(Shown::Array(items.iter(), false));
                }
                Self::Object(object) => {
                    out.write_str("{")?;
                    stack.push(Shown::Object(object.0.iter(), false));
                }
            }
            current = loop {
                let Some(top) = stack.last_mut() else {
                    return Ok(());
                };
                let (next, started) = match top {
                    Shown::Array(items, started) => {
                        (items.next().map(|item| (None, item)), started)
                    }
                    Shown::Object(pairs, started) => {
                        (pairs.next().map(|(name, item)| (Some(name), item)), started)
                    }
                };
                match next {
                    Some((name, item)) => {
                        if core::mem::replace(started, true) {
                            out.write_str(", ")?;
                        }
                        if let Some(name) = name {
                            write!(out, "{name:?}: ")?;
                        }
                        break item;
                    }
                    None => out.write_str(match stack.pop() {
                        Some(Shown::Object(..)) => "}",
                        Some(Shown::Array(..)) | None => "]",
                    })?,
                }
            };
        }
    }
}

enum Shown<'a> {
    Array(core::slice::Iter<'a, Json>, bool),
    Object(core::slice::Iter<'a, (String, Json)>, bool),
}

enum Scalar<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(FiniteF64),
    String(&'a str),
}

enum Node<'a, T> {
    Leaf(Scalar<'a>),
    Open(Partial<'a, T>),
}

enum Partial<'a, T> {
    Array(Vec<T>, core::slice::Iter<'a, Json>),
    Object(
        Vec<(&'a str, T)>,
        core::slice::Iter<'a, (String, Json)>,
        &'a str,
    ),
}

impl<'a, T> Partial<'a, T> {
    fn enter(json: &'a Json) -> Node<'a, T> {
        match json {
            Json::Null => Node::Leaf(Scalar::Null),
            Json::Bool(flag) => Node::Leaf(Scalar::Bool(*flag)),
            Json::Int(int) => Node::Leaf(Scalar::Int(*int)),
            Json::Float(float) => Node::Leaf(Scalar::Float(*float)),
            Json::String(string) => Node::Leaf(Scalar::String(string)),
            Json::Array(items) => {
                Node::Open(Self::Array(Vec::with_capacity(items.len()), items.iter()))
            }
            Json::Object(object) => Node::Open(Self::Object(
                Vec::with_capacity(object.len()),
                object.0.iter(),
                "",
            )),
        }
    }

    fn next(&mut self) -> Option<&'a Json> {
        match self {
            Self::Array(_, rest) => rest.next(),
            Self::Object(_, rest, key) => rest.next().map(|(name, item)| {
                *key = name;
                item
            }),
        }
    }

    fn push(&mut self, built: T) {
        match self {
            Self::Array(items, _) => items.push(built),
            Self::Object(pairs, _, key) => pairs.push((key, built)),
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
            Self::Array(items, _) => Json::Array(JsonArray(items)),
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
