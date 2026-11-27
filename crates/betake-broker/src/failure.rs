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
use crate::input::InputRefusal;

pub const EXECUTION_TIMEOUT: &str = "request exceeded its execution timeout";
const INVALID_REQUEST: &str = "invalid_request";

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
    #[error(transparent)]
    Input(#[from] InputRefusal),
    #[error("{0}")]
    InvalidUpload(String),
    #[error("{}", noted(.failure, .notices))]
    Noted {
        failure: Box<RequestFailure>,
        notices: Vec<String>,
    },
}

fn noted(failure: &RequestFailure, notices: &[String]) -> String {
    std::iter::once(failure.to_string())
        .chain(notices.iter().cloned())
        .collect::<Vec<_>>()
        .join("; ")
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
            Self::Input(refusal) => refusal.code(),
            Self::InvalidUpload(_) => ErrorCode::UnsupportedOperation,
            Self::Noted { failure, .. } => failure.code(),
        }
    }

    pub fn noted(self, notices: Vec<String>) -> Self {
        if notices.is_empty() {
            return self;
        }
        if let Self::Noted {
            failure,
            notices: mut earlier,
        } = self
        {
            earlier.extend(notices);
            return Self::Noted {
                failure,
                notices: earlier,
            };
        }
        Self::Noted {
            failure: Box::new(self),
            notices,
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
            | Self::TimedOut(_)
            | Self::Input(_)
            | Self::InvalidUpload(_)
            | Self::Noted { .. } => EngineFailure::Failed {
                code: self.code(),
                detail: self.to_string(),
            },
        }
    }

    pub fn to_wire(&self) -> Option<Failure> {
        let code = if let Self::InvalidUpload(_) = self {
            WireCode::parse(&JsonString::from(INVALID_REQUEST))
        } else {
            wire_code(self.code())
        };
        Some(Failure {
            code,
            detail: NonEmptyText::new(self.to_string())?,
        })
    }
}

pub fn wire_code(code: ErrorCode) -> WireCode {
    WireCode::parse(&JsonString::from(code.to_string()))
}
