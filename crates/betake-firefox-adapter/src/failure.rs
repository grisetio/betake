use betake_adapter_protocol::Operation;
use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, DriverFailure, ErrorCode, LaunchFailed, LaunchFailureCause,
    PlainFailure, SanitizedCause, Unexpected,
};

use crate::channel::CallError;
use crate::extension_wire::WireError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the request was cancelled")]
    Cancelled,
    #[error("the request's deadline expired")]
    DeadlineExpired,
    #[error("the browser is not running")]
    NotRunning,
    #[error("the browser channel closed")]
    ChannelLost,
    #[error("the browser failed the request")]
    EngineFailed,
    #[error("the browser failed its liveness probe")]
    ProbeFailed,
    #[error("tab was not found")]
    TabNotFound,
    #[error("the tab ID is already in use")]
    TabIdInUse,
    #[error("the browser tab could not be created")]
    TabNotCreated,
    #[error("the browser described no tab")]
    TabNotDescribed,
    #[error("{detail}")]
    Launch {
        cause: LaunchFailureCause,
        detail: &'static str,
    },
    #[error("the browser exited while starting")]
    ExitedWhileStarting,
    #[error("the browser failed to start and its process did not exit")]
    StartLeftAProcess,
    #[error("the browser process did not exit; its profile is still in use")]
    DidNotExit,
    #[error("the browser is already started")]
    AlreadyStarted,
    #[error("this adapter does not support {0}")]
    Unsupported(Operation),
    #[error(transparent)]
    Wire(#[from] WireError),
}

impl Failure {
    pub fn answered_by_the_browser(&self) -> bool {
        matches!(self, Self::EngineFailed | Self::TabNotFound)
    }
}

impl From<CallError> for Failure {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Lost => Self::ChannelLost,
            CallError::Wire(error) => Self::Wire(error),
        }
    }
}

impl From<Failure> for AdapterError {
    fn from(failure: Failure) -> Self {
        let detail = failure.to_string();
        let driver_failure = |cause, detail| {
            Self::DriverFailure(DriverFailure {
                stage: DiagnosticStage::Transport,
                cause,
                code: ErrorCode::BrowserCrashed,
                detail,
            })
        };
        let code = match failure {
            Failure::Cancelled => return Self::Cancelled,
            Failure::DeadlineExpired => return Self::DeadlineExpired,
            Failure::ChannelLost => {
                return driver_failure(SanitizedCause::EngineTransportFailure, detail);
            }
            Failure::EngineFailed => {
                return driver_failure(SanitizedCause::EnginePageFailure, detail);
            }
            Failure::Launch { cause, .. } => {
                return Self::LaunchFailed(LaunchFailed { cause, detail });
            }
            Failure::AlreadyStarted | Failure::Wire(_) => {
                return Self::Unexpected(Unexpected { detail });
            }
            Failure::NotRunning
            | Failure::ProbeFailed
            | Failure::TabNotCreated
            | Failure::TabNotDescribed
            | Failure::ExitedWhileStarting
            | Failure::StartLeftAProcess
            | Failure::DidNotExit => ErrorCode::BrowserCrashed,
            Failure::TabNotFound => ErrorCode::NotFound,
            Failure::TabIdInUse => ErrorCode::BrowserStateChanged,
            Failure::Unsupported(_) => ErrorCode::UnsupportedOperation,
        };
        Self::Failed(PlainFailure { code, detail })
    }
}
