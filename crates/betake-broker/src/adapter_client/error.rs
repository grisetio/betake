use std::io::{self, Write};

use betake_adapter_protocol::types::AdapterError;
use betake_adapter_protocol::{Operation, SendError};
use betake_core::{ErrorCode, LaunchFailureCause};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the browser adapter broke the protocol")]
pub struct BrokeProtocol;

impl BrokeProtocol {
    pub const fn code(self) -> ErrorCode {
        ErrorCode::BrowserCrashed
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum EngineError {
    #[error("the adapter failed the request: {}", .0.tag())]
    Adapter(AdapterError),
    #[error("the adapter declared no capability of {0}")]
    Unsupported(Operation),
    #[error(transparent)]
    Unsendable(SendError),
    #[error("the browser channel closed")]
    Lost,
    #[error("too many requests are waiting for the browser adapter")]
    Backpressure,
    #[error(transparent)]
    Violation(#[from] BrokeProtocol),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkEnd {
    Lost,
    BrokeProtocol,
    Closed,
}

impl LinkEnd {
    pub(super) fn error(self) -> EngineError {
        match self {
            Self::Lost | Self::Closed => EngineError::Lost,
            Self::BrokeProtocol => EngineError::Violation(BrokeProtocol),
        }
    }
}

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("the browser adapter could not start: {0}")]
    Spawn(#[source] io::Error),
    #[error("{detail}")]
    Refused { detail: String },
    #[error("the browser adapter exited before its welcome")]
    NoWelcome,
    #[error("the browser adapter sent no welcome in time")]
    Silent,
}

impl ConnectError {
    pub fn cause(&self) -> Option<LaunchFailureCause> {
        match self {
            Self::Spawn(_) => None,
            Self::Refused { .. } => Some(LaunchFailureCause::DriverProtocolIncompatible),
            Self::NoWelcome => Some(LaunchFailureCause::ChannelRefused),
            Self::Silent => Some(LaunchFailureCause::Timeout),
        }
    }
}

#[derive(Debug, Error)]
pub enum Unreaped {
    #[error("the browser adapter could not be killed: {0}")]
    Kill(#[source] io::Error),
    #[error("the browser adapter did not exit after it was killed")]
    Stuck,
}

impl Unreaped {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::Kill(_) | Self::Stuck => ErrorCode::BrowserCrashed,
        }
    }
}

pub(super) fn report_broken_protocol(detail: &str) {
    let _ = writeln!(io::stderr(), "betake: {BrokeProtocol}: {detail}");
}

pub(super) fn report_unreaped(unreaped: &Unreaped) {
    let _ = writeln!(io::stderr(), "betake: {unreaped}");
}
