macro_rules! named {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            pub fn named(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }

        impl From<$name> for $crate::wire::json::Json {
            fn from(value: $name) -> Self {
                Self::String(value.as_str().to_owned())
            }
        }
    };
}

mod base64;
pub mod command;
pub mod error;
pub mod event;
pub mod frame;
pub mod handshake;
pub mod ids;
pub mod incoming;
pub mod json;
pub mod obstacle;
pub mod stream;
