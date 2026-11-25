use thiserror::Error;

use super::frame::Frame;
use super::json::{Json, Object};

pub const PROTOCOL_NAME: &str = "betake-firefox";
pub const SUPPORTED_VERSIONS: [u64; 1] = [1];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64);

impl Version {
    pub fn supported(number: u64) -> Option<Self> {
        SUPPORTED_VERSIONS.contains(&number).then_some(Self(number))
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HandshakeFailure {
    #[error("the browser sent no valid hello")]
    NotHello,
    #[error("the browser's driver speaks no protocol version this broker supports")]
    Incompatible,
    #[error("the browser's hello was malformed")]
    Malformed,
}

impl HandshakeFailure {
    pub fn launch_cause(self) -> &'static str {
        match self {
            Self::NotHello | Self::Malformed => "channel_refused",
            Self::Incompatible => "driver_protocol_incompatible",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Welcome(Version),
    Refused,
}

impl Reply {
    pub fn message(self) -> Object {
        match self {
            Self::Welcome(version) => Object::new()
                .with("type", "welcome")
                .with("version", version.get()),
            Self::Refused => Object::new()
                .with("type", "refused")
                .with("versions", SUPPORTED_VERSIONS.to_vec()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Greeting {
    pub reply: Option<Reply>,
    pub outcome: Result<Version, HandshakeFailure>,
}

pub fn negotiate_version(hello: &Object) -> Result<Version, HandshakeFailure> {
    let offered = hello.get("versions").and_then(Json::as_array);
    let (Some("hello"), Some(PROTOCOL_NAME), Some(offered)) =
        (hello.text("type"), hello.text("protocol"), offered)
    else {
        return Err(HandshakeFailure::NotHello);
    };
    offered
        .iter()
        .filter_map(|version| version.as_u64().and_then(Version::supported))
        .max()
        .ok_or(HandshakeFailure::Incompatible)
}

pub fn greet(first: Option<&Frame>) -> Greeting {
    match first {
        Some(Frame::Message(hello)) => match negotiate_version(hello) {
            Ok(version) => Greeting {
                reply: Some(Reply::Welcome(version)),
                outcome: Ok(version),
            },
            Err(failure) => Greeting {
                reply: Some(Reply::Refused),
                outcome: Err(failure),
            },
        },
        Some(Frame::Binary(_)) => Greeting {
            reply: None,
            outcome: Err(HandshakeFailure::NotHello),
        },
        None => Greeting {
            reply: None,
            outcome: Err(HandshakeFailure::Malformed),
        },
    }
}
