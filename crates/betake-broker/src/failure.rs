use betake_core::python_text::Repr;
use betake_core::{AdmissionError, ErrorCode, NotBuilt, OutcomeError};
use betake_protocol::{ErrorCode as WireCode, Failure, JsonString, NonEmptyText, OperationError};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RequestFailure {
    #[error(transparent)]
    Admission(#[from] AdmissionError),
    #[error(transparent)]
    UnknownOperation(#[from] OperationError),
    #[error(transparent)]
    NotBuilt(#[from] NotBuilt),
    #[error(transparent)]
    Outcome(#[from] OutcomeError),
    #[error("operation {} is unavailable", Repr::of(.0))]
    UnknownLogOperation(String),
    #[error("full output exceeds the 16 MiB ceiling; narrow the request")]
    OutputCeiling,
}

impl RequestFailure {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Admission(error) => error.code(),
            Self::UnknownOperation(_) | Self::UnknownLogOperation(_) => {
                ErrorCode::UnsupportedOperation
            }
            Self::NotBuilt(error) => error.code(),
            Self::Outcome(error) => error.code(),
            Self::OutputCeiling => ErrorCode::OutputTooLarge,
        }
    }

    pub fn to_wire(&self) -> Option<Failure> {
        Some(Failure {
            code: wire_code(self.code()),
            detail: NonEmptyText::new(self.to_string())?,
        })
    }
}

pub fn wire_code(code: ErrorCode) -> WireCode {
    WireCode::parse(&JsonString::from(code.to_string()))
}
