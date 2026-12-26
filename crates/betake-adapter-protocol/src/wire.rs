use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value};
use bytes::Bytes;

use crate::error::{Violation, invalid};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Named(&'static str),
    List(Box<Shape>),
    Option(Box<Shape>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Definition {
    Struct(Vec<(&'static str, Shape)>),
    Enum(Vec<&'static str>),
    Union {
        tag: &'static str,
        variants: Vec<(&'static str, &'static str)>,
    },
    Token,
}

#[derive(Debug, Default)]
pub struct AttachmentsOut(Vec<Bytes>);

impl AttachmentsOut {
    pub(crate) fn push(&mut self, payload: Bytes) -> usize {
        self.0.push(payload);
        self.0.len() - 1
    }

    pub(crate) fn into_inner(self) -> Vec<Bytes> {
        self.0
    }
}

#[derive(Debug, Default)]
pub struct AttachmentsIn(Vec<Option<Bytes>>);

impl AttachmentsIn {
    pub(crate) fn new(frames: Vec<Bytes>) -> Self {
        Self(frames.into_iter().map(Some).collect())
    }

    fn take(&mut self, index: &Value) -> Result<Bytes, Violation> {
        let slot = match index {
            Value::Integer(integer) => integer
                .as_i64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.0.get_mut(index)),
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        };
        let slot = slot.ok_or_else(|| invalid("names no attachment"))?;
        slot.take()
            .ok_or_else(|| invalid("names an attachment already used"))
    }

    pub(crate) fn finish(&self) -> Result<(), Violation> {
        if self.0.iter().all(Option::is_none) {
            Ok(())
        } else {
            Err(invalid("an attachment is not referenced"))
        }
    }
}

pub trait Wire: Sized {
    fn shape() -> Shape;
    fn to_wire(&self, out: &mut AttachmentsOut) -> Value;
    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation>;
}

pub trait Named: Wire {
    const NAME: &'static str;
    fn definition() -> Definition;
}

pub trait Fields: Sized {
    fn field_shapes() -> Vec<(&'static str, Shape)>;
    fn write_fields(&self, object: &mut Object, out: &mut AttachmentsOut);
    fn read_fields(
        object: &Object,
        input: &mut AttachmentsIn,
        extra: &[&str],
    ) -> Result<Self, Violation>;
}

pub(crate) fn wire_name(rust: &'static str) -> &'static str {
    rust.strip_prefix("r#").unwrap_or(rust)
}

pub(crate) fn is_key(key: &JsonString, name: &str) -> bool {
    key.units().iter().copied().eq(name.encode_utf16())
}

pub(crate) fn expect_keys(
    object: &Object,
    names: &[&str],
    extra: &[&str],
) -> Result<(), Violation> {
    let unknown = object
        .iter()
        .find(|(key, _)| !names.iter().chain(extra).any(|name| is_key(key, name)));
    match unknown {
        Some((key, _)) => Err(invalid(format!("{key} is not a field"))),
        None => Ok(()),
    }
}

pub(crate) fn as_object<'a>(value: &'a Value, what: &str) -> Result<&'a Object, Violation> {
    match value {
        Value::Object(object) => Ok(object),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_) => Err(invalid(format!("{what} must be an object"))),
    }
}

pub(crate) fn read_field<T: Wire>(
    object: &Object,
    name: &'static str,
    input: &mut AttachmentsIn,
) -> Result<T, Violation> {
    let value = object
        .get(name)
        .ok_or_else(|| invalid(format!("{name} is missing")))?;
    T::from_wire(value, input).map_err(|violation| violation.within(name))
}

pub(crate) fn text(value: &Value) -> Result<String, Violation> {
    match value {
        Value::String(text) => text
            .to_utf8()
            .ok_or_else(|| invalid("a string holds a lone surrogate")),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => Err(invalid("must be a string")),
    }
}

pub(crate) fn integer(value: &Value) -> Result<i64, Violation> {
    match value {
        Value::Integer(integer) => integer
            .as_i64()
            .ok_or_else(|| invalid("an integer is beyond 64 bits")),
        Value::Null
        | Value::Bool(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => Err(invalid("must be a 64-bit integer")),
    }
}

pub(crate) fn string_value(text: &str) -> Value {
    Value::String(JsonString::from(text))
}

impl Wire for bool {
    fn shape() -> Shape {
        Shape::Named("bool")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        Value::Bool(*self)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        match value {
            Value::Bool(flag) => Ok(*flag),
            Value::Null
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => Err(invalid("must be a boolean")),
        }
    }
}

impl Wire for i64 {
    fn shape() -> Shape {
        Shape::Named("int")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        Value::Integer(Integer::from(*self))
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        integer(value)
    }
}

impl Wire for FiniteF64 {
    fn shape() -> Shape {
        Shape::Named("float")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        Value::Float(*self)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        match value {
            Value::Float(float) => Ok(*float),
            Value::Integer(_) => FiniteF64::new(integer(value)? as f64)
                .ok_or_else(|| invalid("must be a finite number")),
            Value::Null
            | Value::Bool(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => Err(invalid("must be a number")),
        }
    }
}

impl Wire for String {
    fn shape() -> Shape {
        Shape::Named("string")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        string_value(self)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        text(value)
    }
}

impl Wire for Bytes {
    fn shape() -> Shape {
        Shape::Named("bytes")
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        let index = out.push(self.clone());
        Value::Integer(Integer::from(i64::try_from(index).unwrap_or(i64::MAX)))
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        input.take(value)
    }
}

impl Wire for () {
    fn shape() -> Shape {
        Shape::Named("unit")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        Value::Null
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        match value {
            Value::Null => Ok(()),
            Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => Err(invalid("must be null")),
        }
    }
}

impl<T: Wire> Wire for Option<T> {
    fn shape() -> Shape {
        Shape::Option(Box::new(T::shape()))
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        self.as_ref().map_or(Value::Null, |item| item.to_wire(out))
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        match value {
            Value::Null => Ok(None),
            Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => T::from_wire(value, input).map(Some),
        }
    }
}

impl<T: Wire> Wire for Box<T> {
    fn shape() -> Shape {
        T::shape()
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        T::to_wire(self, out)
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        T::from_wire(value, input).map(Self::new)
    }
}

impl<T: Named> Named for Box<T> {
    const NAME: &'static str = T::NAME;

    fn definition() -> Definition {
        T::definition()
    }
}

impl<T: Fields> Fields for Box<T> {
    fn field_shapes() -> Vec<(&'static str, Shape)> {
        T::field_shapes()
    }

    fn write_fields(&self, object: &mut Object, out: &mut AttachmentsOut) {
        T::write_fields(self, object, out);
    }

    fn read_fields(
        object: &Object,
        input: &mut AttachmentsIn,
        extra: &[&str],
    ) -> Result<Self, Violation> {
        T::read_fields(object, input, extra).map(Self::new)
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn shape() -> Shape {
        Shape::List(Box::new(T::shape()))
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        Value::Array(self.iter().map(|item| item.to_wire(out)).collect())
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        match value {
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    T::from_wire(item, input)
                        .map_err(|violation| violation.within(&format!("{index}")))
                })
                .collect(),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_) => Err(invalid("must be a list")),
        }
    }
}

macro_rules! pick_name {
    ($name:ident) => {
        stringify!($name)
    };
    ($name:ident, $wire:literal) => {
        $wire
    };
}

macro_rules! impl_fields {
    ($name:ident { $($field:ident : $ty:ty),* }) => {
        impl $crate::wire::Fields for $name {
            fn field_shapes() -> ::alloc::vec::Vec<(&'static str, $crate::wire::Shape)> {
                ::alloc::vec![$(
                    ($crate::wire::wire_name(stringify!($field)), <$ty as $crate::wire::Wire>::shape()),
                )*]
            }

            fn write_fields(
                &self,
                object: &mut ::betake_protocol::Object,
                out: &mut $crate::wire::AttachmentsOut,
            ) {
                let _ = (&object, &out);
                $(
                    object.insert(
                        $crate::wire::wire_name(stringify!($field)),
                        $crate::wire::Wire::to_wire(&self.$field, out),
                    );
                )*
            }

            fn read_fields(
                object: &::betake_protocol::Object,
                input: &mut $crate::wire::AttachmentsIn,
                extra: &[&str],
            ) -> Result<Self, $crate::error::Violation> {
                let _ = &input;
                $crate::wire::expect_keys(
                    object,
                    &[$($crate::wire::wire_name(stringify!($field))),*],
                    extra,
                )?;
                Ok(Self {
                    $($field: $crate::wire::read_field(
                        object,
                        $crate::wire::wire_name(stringify!($field)),
                        input,
                    )?,)*
                })
            }
        }
    };
}

macro_rules! wire_struct {
    (
        $(#[$meta:meta])*
        $name:ident $(= $wire:literal)? {
            $($(#[$field_meta:meta])* $field:ident : $ty:ty),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $($(#[$field_meta])* pub $field: $ty,)*
        }

        $crate::wire::impl_fields!($name { $($field : $ty),* });

        impl $crate::wire::Named for $name {
            const NAME: &'static str = $crate::wire::pick_name!($name $(, $wire)?);

            fn definition() -> $crate::wire::Definition {
                $crate::wire::Definition::Struct(<Self as $crate::wire::Fields>::field_shapes())
            }
        }

        impl $crate::wire::Wire for $name {
            fn shape() -> $crate::wire::Shape {
                $crate::wire::Shape::Named(<Self as $crate::wire::Named>::NAME)
            }

            fn to_wire(&self, out: &mut $crate::wire::AttachmentsOut) -> ::betake_protocol::Value {
                let mut object = ::betake_protocol::Object::new();
                $crate::wire::Fields::write_fields(self, &mut object, out);
                ::betake_protocol::Value::Object(object)
            }

            fn from_wire(
                value: &::betake_protocol::Value,
                input: &mut $crate::wire::AttachmentsIn,
            ) -> Result<Self, $crate::error::Violation> {
                let object = $crate::wire::as_object(value, <Self as $crate::wire::Named>::NAME)?;
                <Self as $crate::wire::Fields>::read_fields(object, input, &[])
            }
        }
    };
}

macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $($variant:ident = $text:literal),* $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant,)*
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($text => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl $crate::wire::Named for $name {
            const NAME: &'static str = stringify!($name);

            fn definition() -> $crate::wire::Definition {
                $crate::wire::Definition::Enum(::alloc::vec![$($text),*])
            }
        }

        impl $crate::wire::Wire for $name {
            fn shape() -> $crate::wire::Shape {
                $crate::wire::Shape::Named(stringify!($name))
            }

            fn to_wire(&self, _: &mut $crate::wire::AttachmentsOut) -> ::betake_protocol::Value {
                $crate::wire::string_value(self.as_str())
            }

            fn from_wire(
                value: &::betake_protocol::Value,
                _: &mut $crate::wire::AttachmentsIn,
            ) -> Result<Self, $crate::error::Violation> {
                let text = $crate::wire::text(value)?;
                Self::from_name(&text).ok_or_else(|| {
                    $crate::error::invalid(::alloc::format!("{text:?} is not a {}", stringify!($name)))
                })
            }
        }
    };
}

macro_rules! bind {
    ($binding:ident, $ty:ty) => {
        $binding
    };
}

macro_rules! variant_struct {
    () => {
        "Nothing"
    };
    ($ty:ty) => {
        <$ty as $crate::wire::Named>::NAME
    };
}

macro_rules! write_variant {
    ($object:ident, $out:ident) => {};
    ($object:ident, $out:ident, $inner:ident, $ty:ty) => {
        $crate::wire::Fields::write_fields($inner, &mut $object, $out)
    };
}

macro_rules! read_variant {
    ($object:ident, $input:ident, $tag:expr, $variant:ident) => {{
        $crate::wire::expect_keys($object, &[], &[$tag])?;
        Self::$variant
    }};
    ($object:ident, $input:ident, $tag:expr, $variant:ident, $ty:ty) => {
        Self::$variant(<$ty as $crate::wire::Fields>::read_fields(
            $object,
            $input,
            &[$tag],
        )?)
    };
}

macro_rules! wire_union {
    (
        $(#[$meta:meta])*
        $name:ident tag $tag:literal {
            $($(#[$variant_meta:meta])* $variant:ident = $text:literal $(($ty:ty))?),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub enum $name {
            $($(#[$variant_meta])* $variant $(($ty))?,)*
        }

        impl $name {
            pub fn tag(&self) -> &'static str {
                match self {
                    $(Self::$variant $(($crate::wire::bind!(_inner, $ty)))? => $text,)*
                }
            }
        }

        impl $crate::wire::Named for $name {
            const NAME: &'static str = stringify!($name);

            fn definition() -> $crate::wire::Definition {
                $crate::wire::Definition::Union {
                    tag: $tag,
                    variants: ::alloc::vec![$(($text, $crate::wire::variant_struct!($($ty)?))),*],
                }
            }
        }

        impl $crate::wire::Wire for $name {
            fn shape() -> $crate::wire::Shape {
                $crate::wire::Shape::Named(stringify!($name))
            }

            fn to_wire(&self, out: &mut $crate::wire::AttachmentsOut) -> ::betake_protocol::Value {
                let mut object = ::betake_protocol::Object::new();
                object.insert($tag, $crate::wire::string_value(self.tag()));
                match self {
                    $(Self::$variant $(($crate::wire::bind!(inner, $ty)))? => {
                        $crate::wire::write_variant!(object, out $(, inner, $ty)?);
                    })*
                }
                ::betake_protocol::Value::Object(object)
            }

            fn from_wire(
                value: &::betake_protocol::Value,
                input: &mut $crate::wire::AttachmentsIn,
            ) -> Result<Self, $crate::error::Violation> {
                let _ = &input;
                let object = $crate::wire::as_object(value, stringify!($name))?;
                let tag = object
                    .get($tag)
                    .map($crate::wire::text)
                    .transpose()?
                    .unwrap_or_default();
                Ok(match tag.as_str() {
                    $($text => $crate::wire::read_variant!(object, input, $tag, $variant $(, $ty)?),)*
                    _ => {
                        return Err($crate::error::invalid(::alloc::format!(
                            "{tag:?} is no variant of {}",
                            stringify!($name)
                        )));
                    }
                })
            }
        }
    };
}

pub(crate) use {
    bind, impl_fields, pick_name, read_variant, variant_struct, wire_enum, wire_struct, wire_union,
    write_variant,
};
