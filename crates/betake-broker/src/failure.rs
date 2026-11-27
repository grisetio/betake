use betake_core::browser::Refusal;
use betake_core::handoff_machine::{CommandRefusal, StartRefusal, TakeBackRefusal};
use betake_core::python_text::Repr;
use betake_core::refs::{ObservationRefusal, RefRefusal};
use betake_core::{
    AdmissionError, ErrorCode, NotBuilt, OutcomeError, PageError, SiteRefusal, TabError,
};
use betake_protocol::{ErrorCode as WireCode, Failure, JsonString, NonEmptyText, OperationError};
use thiserror::Error;

use crate::capture::CaptureRefusal;
use crate::engine::EngineFailure;

pub const EXECUTION_TIMEOUT: &str = "request exceeded its execution timeout";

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
    #[error(transparent)]
    Gate(#[from] Refusal),
    #[error(transparent)]
    Engine(#[from] EngineFailure),
    #[error(transparent)]
    Tab(#[from] TabError),
    #[error(transparent)]
    Capture(#[from] CaptureRefusal),
    #[error(transparent)]
    Site(#[from] SiteRefusal),
    #[error(transparent)]
    Page(#[from] PageError),
    #[error(transparent)]
    Ref(#[from] RefRefusal),
    #[error(transparent)]
    Observation(#[from] ObservationRefusal),
    #[error("element inspection failed")]
    InspectionFailed,
    #[error("attribute was not found")]
    AttributeMissing,
    #[error("{0}")]
    NoMatches(String),
    #[error("{}", EXECUTION_TIMEOUT)]
    Deadline,
    #[error(transparent)]
    HandoffStart(#[from] StartRefusal),
    #[error(transparent)]
    HandoffCommand(#[from] CommandRefusal),
    #[error(transparent)]
    HandoffTakeBack(#[from] TakeBackRefusal),
    #[error("{0}")]
    MachineSetup(String),
    #[error("{0}")]
    ViewRefused(String),
    #[error("{0}")]
    TimedOut(&'static str),
}

impl RequestFailure {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Admission(error) => error.code(),
            Self::UnknownOperation(_) | Self::UnknownLogOperation(_) | Self::ViewRefused(_) => {
                ErrorCode::UnsupportedOperation
            }
            Self::NotBuilt(error) => error.code(),
            Self::Outcome(error) => error.code(),
            Self::OutputCeiling => ErrorCode::OutputTooLarge,
            Self::Gate(refusal) => refusal.code(),
            Self::Engine(failure) => failure.code(),
            Self::Tab(error) => error.code(),
            Self::Capture(refusal) => refusal.code(),
            Self::Site(refusal) => refusal.code(),
            Self::Page(error) => error.code(),
            Self::Ref(refusal) => refusal.code(),
            Self::Observation(refusal) => refusal.code(),
            Self::InspectionFailed => ErrorCode::BrowserCrashed,
            Self::AttributeMissing | Self::NoMatches(_) => ErrorCode::NotFound,
            Self::HandoffStart(refusal) => refusal.code(),
            Self::HandoffCommand(refusal) => refusal.code(),
            Self::HandoffTakeBack(refusal) => refusal.code(),
            Self::MachineSetup(_) => ErrorCode::IdentityIncompatible,
            Self::Deadline | Self::TimedOut(_) => ErrorCode::WaitTimeout,
        }
    }

    pub fn into_engine(self) -> EngineFailure {
        match self {
            Self::Engine(failure) => failure,
            Self::Admission(_)
            | Self::UnknownOperation(_)
            | Self::NotBuilt(_)
            | Self::Outcome(_)
            | Self::UnknownLogOperation(_)
            | Self::OutputCeiling
            | Self::Gate(_)
            | Self::Tab(_)
            | Self::Capture(_)
            | Self::Site(_)
            | Self::Page(_)
            | Self::Ref(_)
            | Self::Observation(_)
            | Self::InspectionFailed
            | Self::AttributeMissing
            | Self::NoMatches(_)
            | Self::Deadline
            | Self::HandoffStart(_)
            | Self::HandoffCommand(_)
            | Self::HandoffTakeBack(_)
            | Self::MachineSetup(_)
            | Self::ViewRefused(_)
            | Self::TimedOut(_) => EngineFailure::Failed {
                code: self.code(),
                detail: self.to_string(),
            },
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
