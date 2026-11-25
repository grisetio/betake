use std::collections::BTreeSet;
use std::fmt;

use thiserror::Error;

use crate::error_code::ErrorCode;
use crate::python_text::Repr;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AdmissionError {
    #[error("peer was not accepted")]
    AuthenticationFailed,
    #[error("invalid_handshake: this broker path requires a command connection")]
    NotCommandRole,
    #[error("client supports protocol major {client}, broker supports major {broker}")]
    MajorMismatch { client: u32, broker: u32 },
    #[error(
        "no common protocol minor: client {}, broker {}",
        PythonList(.client),
        PythonList(.broker)
    )]
    NoCommonMinor {
        client: BTreeSet<u32>,
        broker: BTreeSet<u32>,
    },
    #[error("operation {} does not exist in protocol 1.{negotiated}", Repr::of(.operation))]
    OperationMissing { operation: String, negotiated: u32 },
    #[error(
        "operation {} requires protocol 1.{introduced}, negotiated 1.{negotiated}",
        Repr::of(.operation)
    )]
    OperationTooNew {
        operation: String,
        introduced: u32,
        negotiated: u32,
    },
    #[error("the operational journal failed; repair storage and restart the broker")]
    JournalFailed,
    #[error("request waited past the queue deadline without starting")]
    QueueTimeout,
}

impl AdmissionError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::AuthenticationFailed => ErrorCode::AuthenticationFailed,
            Self::NotCommandRole => ErrorCode::ProtocolViolation,
            Self::MajorMismatch { .. } | Self::NoCommonMinor { .. } => {
                ErrorCode::IncompatibleProtocol
            }
            Self::OperationMissing { .. } | Self::OperationTooNew { .. } => {
                ErrorCode::UnsupportedOperation
            }
            Self::JournalFailed => ErrorCode::JournalFailed,
            Self::QueueTimeout => ErrorCode::QueueTimeout,
        }
    }
}

struct PythonList<'a>(&'a BTreeSet<u32>);

impl fmt::Display for PythonList<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[")?;
        for (index, minor) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str(", ")?;
            }
            write!(formatter, "{minor}")?;
        }
        formatter.write_str("]")
    }
}
