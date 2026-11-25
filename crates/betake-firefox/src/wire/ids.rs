use std::num::NonZeroU64;

use super::json::{Json, Object};

macro_rules! text_ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn new(text: impl Into<String>) -> Self {
                Self(text.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&$name> for Json {
            fn from(id: &$name) -> Self {
                Self::String(id.0.clone())
            }
        }
    )+};
}

macro_rules! number_ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u64);

        impl $name {
            pub fn new(number: u64) -> Self {
                Self(number)
            }

            pub fn get(self) -> u64 {
                self.0
            }
        }

        impl From<$name> for Json {
            fn from(id: $name) -> Self {
                id.0.into()
            }
        }
    )+};
}

text_ids!(
    TabHandle,
    DialogHandle,
    DownloadHandle,
    DataRequest,
    StopToken
);
number_ids!(FrameId, JarId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(NonZeroU64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamId(NonZeroU64);

impl RequestId {
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    pub fn new(number: u64) -> Option<Self> {
        NonZeroU64::new(number).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }

    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl StreamId {
    pub fn new(number: u64) -> Option<Self> {
        NonZeroU64::new(number).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

impl From<RequestId> for Json {
    fn from(id: RequestId) -> Self {
        id.get().into()
    }
}

impl From<StreamId> for Json {
    fn from(id: StreamId) -> Self {
        id.get().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ElementMarker {
    pub element: String,
    pub document: String,
}

impl From<&ElementMarker> for Json {
    fn from(marker: &ElementMarker) -> Self {
        Object::new()
            .with("$element", marker.element.as_str())
            .with("$document", marker.document.as_str())
            .into()
    }
}
