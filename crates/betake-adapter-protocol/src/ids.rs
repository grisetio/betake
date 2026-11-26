use alloc::string::String;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use betake_protocol::{Integer, MAX_FRAME_BYTES, Value};

use crate::error::{Violation, invalid};
use crate::framing::MAX_MESSAGE_BYTES;
use crate::wire::{
    AttachmentsIn, AttachmentsOut, Definition, Named, Shape, Wire, integer, string_value, text,
};

macro_rules! positive_int {
    ($name:ident, $what:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(i64);

        impl $name {
            pub const MIN: Self = Self(1);

            pub fn new(value: i64) -> Option<Self> {
                (value >= 1).then_some(Self(value))
            }

            pub fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "{}", self.0)
            }
        }

        impl Wire for $name {
            fn shape() -> Shape {
                Shape::Named("int")
            }

            fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
                Value::Integer(Integer::from(self.0))
            }

            fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
                Self::new(integer(value)?).ok_or_else(|| invalid($what))
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionKey(u64);

impl SessionKey {
    pub(crate) fn fresh() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(LAST.fetch_add(1, Ordering::Relaxed))
    }
}

positive_int!(RequestId, "a request id must be a positive 64-bit integer");
positive_int!(DeadlineMs, "deadline_ms must be a positive 64-bit integer");

impl DeadlineMs {
    pub const UNDATED_CLEANUP: Self = Self(10_000);
}

impl RequestId {
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

macro_rules! names_a_request {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub i64);

        impl From<RequestId> for $name {
            fn from(id: RequestId) -> Self {
                Self(id.get())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl Wire for $name {
            fn shape() -> Shape {
                i64::shape()
            }

            fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
                self.0.to_wire(out)
            }

            fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
                i64::from_wire(value, input).map(Self)
            }
        }
    };
}

names_a_request!(StreamId);
names_a_request!(HoldId);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(String);

impl TabId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Wire for TabId {
    fn shape() -> Shape {
        Shape::Named("string")
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        string_value(&self.0)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        text(value).map(Self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ElementTarget(String);

impl ElementTarget {
    pub fn new(token: impl Into<String>) -> Option<Self> {
        let token = token.into();
        (!token.is_empty()).then_some(Self(token))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Named for ElementTarget {
    const NAME: &'static str = "ElementTarget";

    fn definition() -> Definition {
        Definition::Token
    }
}

impl Wire for ElementTarget {
    fn shape() -> Shape {
        Shape::Named(Self::NAME)
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        string_value(&self.0)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        Self::new(text(value)?).ok_or_else(|| invalid("must be a non-empty token"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameLimit(usize);

impl FrameLimit {
    pub const MAX: Self = Self(MAX_FRAME_BYTES);

    pub fn new(bytes: usize) -> Option<Self> {
        (bytes <= MAX_FRAME_BYTES).then_some(Self(bytes))
    }

    pub fn get(self) -> usize {
        self.0
    }
}

impl Default for FrameLimit {
    fn default() -> Self {
        Self::MAX
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageLimit(usize);

impl MessageLimit {
    pub const MAX: Self = Self(MAX_MESSAGE_BYTES);

    pub fn new(bytes: usize) -> Option<Self> {
        (bytes <= MAX_MESSAGE_BYTES).then_some(Self(bytes))
    }

    pub fn get(self) -> usize {
        self.0
    }
}

impl Default for MessageLimit {
    fn default() -> Self {
        Self::MAX
    }
}
