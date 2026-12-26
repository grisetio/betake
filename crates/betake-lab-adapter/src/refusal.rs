use betake_adapter_protocol::Operation;
use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, DriverFailure, ErrorCode, LaunchFailed, NavigationFailed,
    NavigationFailureReason, ObservationFailed, ObservationFailure, PlainFailure, SanitizedCause,
    Unexpected,
};
use betake_page::Obstacle;

use crate::backend::{Failure, NavigateFailure};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(crate) enum Refusal {
    #[error("tab was not found")]
    TabNotFound,
    #[error("tab id {0} is already in use")]
    TabIdTaken(String),
    #[error("element is detached")]
    Detached,
    #[error("the observation failed: {0}")]
    Observation(ObservationFailure),
    #[error("{0}")]
    Page(&'static str),
    #[error("{0}")]
    InvalidReply(&'static str),
    #[error("{0}")]
    NotFound(&'static str),
    #[error("{0}")]
    InvalidTarget(&'static str),
    #[error("{0}")]
    InvalidTargetDetail(String),
    #[error(transparent)]
    Obstructed(Obstacle),
    #[error("{0} wait timed out")]
    WaitTimedOut(&'static str),
    #[error("the navigation failed: {0}")]
    Navigation(NavigationFailureReason),
    #[error("the browser did not start: {}", .0.detail)]
    Launch(LaunchFailed),
    #[error("the tab closed during the request")]
    TabClosed,
    #[error("the browser is not running")]
    Stopped,
    #[error("the browser failed the request")]
    Engine,
    #[error("this adapter does not support {0}")]
    Unserved(Operation),
    #[error("this adapter does not support {0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    Unexpected(&'static str),
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Gone => Self::TabClosed,
            Failure::Stopped => Self::Stopped,
            Failure::Engine(_) => Self::Engine,
        }
    }
}

impl From<NavigateFailure> for Refusal {
    fn from(failure: NavigateFailure) -> Self {
        match failure {
            NavigateFailure::Refused(reason) => Self::Navigation(reason),
            NavigateFailure::Failure(failure) => failure.into(),
        }
    }
}

fn failed(code: ErrorCode, detail: String) -> AdapterError {
    AdapterError::Failed(PlainFailure { code, detail })
}

impl From<Refusal> for AdapterError {
    fn from(refusal: Refusal) -> Self {
        let detail = refusal.to_string();
        match refusal {
            Refusal::TabNotFound | Refusal::NotFound(_) => failed(ErrorCode::NotFound, detail),
            Refusal::Obstructed(Obstacle::Cover(cover)) => Self::Covered(cover),
            Refusal::TabIdTaken(_)
            | Refusal::InvalidTarget(_)
            | Refusal::InvalidTargetDetail(_)
            | Refusal::Obstructed(
                Obstacle::Outside | Obstacle::Through | Obstacle::Beside | Obstacle::Undescribed,
            ) => failed(ErrorCode::InvalidTarget, detail),
            Refusal::Detached => failed(ErrorCode::StaleRef, detail),
            Refusal::Observation(failure) => Self::ObservationFailed(ObservationFailed { failure }),
            Refusal::Page(_) => Self::DriverFailure(DriverFailure {
                stage: DiagnosticStage::Transport,
                cause: SanitizedCause::EnginePageFailure,
                code: ErrorCode::ObservationFailed,
                detail,
            }),
            Refusal::InvalidReply(_) => failed(ErrorCode::ObservationFailed, detail),
            Refusal::WaitTimedOut(_) => failed(ErrorCode::WaitTimeout, detail),
            Refusal::Navigation(reason) => Self::NavigationFailed(NavigationFailed { reason }),
            Refusal::Launch(launch) => Self::LaunchFailed(launch),
            Refusal::TabClosed => failed(ErrorCode::BrowserStateChanged, detail),
            Refusal::Stopped => failed(ErrorCode::BrowserCrashed, detail),
            Refusal::Engine => Self::DriverFailure(DriverFailure {
                stage: DiagnosticStage::Transport,
                cause: SanitizedCause::EnginePageFailure,
                code: ErrorCode::BrowserCrashed,
                detail,
            }),
            Refusal::Unserved(_) | Refusal::Unsupported(_) => {
                failed(ErrorCode::UnsupportedOperation, detail)
            }
            Refusal::Unexpected(_) => Self::Unexpected(Unexpected { detail }),
        }
    }
}
