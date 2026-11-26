use betake_adapter_protocol::Operation;
use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, DriverFailure, ErrorCode, LaunchFailed, LaunchFailureCause,
    NavigationFailed, NavigationFailureReason, PlainFailure, SanitizedCause, Unexpected,
};
use betake_firefox::wire::error::{
    self as engine, ExtensionError, FailureCause, FailureStage, Outcome,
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
    #[error(transparent)]
    Extension(ExtensionError),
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
        matches!(self, Self::Extension(_) | Self::TabNotFound)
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
            Failure::Extension(error) => return extension_error(error.outcome()),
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

fn extension_error(outcome: Outcome) -> AdapterError {
    match outcome {
        Outcome::NavigationFailed(reason) => AdapterError::NavigationFailed(NavigationFailed {
            reason: navigation_reason(reason),
        }),
        Outcome::DeadlineExpired => AdapterError::DeadlineExpired,
        Outcome::ViewerShown => AdapterError::ViewerShown,
        Outcome::UnsupportedCodec => AdapterError::UnsupportedCodec,
        Outcome::Failed { code, detail } => AdapterError::Failed(PlainFailure {
            code: error_code(code),
            detail,
        }),
        Outcome::DriverFailure {
            stage,
            cause,
            code,
            detail,
        } => AdapterError::DriverFailure(DriverFailure {
            stage: match stage {
                FailureStage::TargetValidation => DiagnosticStage::TargetValidation,
                FailureStage::Transport => DiagnosticStage::Transport,
            },
            cause: match cause {
                FailureCause::InvalidTarget => SanitizedCause::InvalidTarget,
                FailureCause::EnginePageFailure => SanitizedCause::EnginePageFailure,
                FailureCause::EngineTransportFailure => SanitizedCause::EngineTransportFailure,
            },
            code: error_code(code),
            detail,
        }),
    }
}

fn error_code(code: engine::ErrorCode) -> ErrorCode {
    match code {
        engine::ErrorCode::NotFound => ErrorCode::NotFound,
        engine::ErrorCode::StaleRef => ErrorCode::StaleRef,
        engine::ErrorCode::BrowserPage => ErrorCode::BrowserPage,
        engine::ErrorCode::UnsupportedOperation => ErrorCode::UnsupportedOperation,
        engine::ErrorCode::InvalidTarget => ErrorCode::InvalidTarget,
        engine::ErrorCode::BrowserCrashed => ErrorCode::BrowserCrashed,
    }
}

fn navigation_reason(reason: engine::NavigationFailureReason) -> NavigationFailureReason {
    match reason {
        engine::NavigationFailureReason::NameNotResolved => {
            NavigationFailureReason::NameNotResolved
        }
        engine::NavigationFailureReason::ConnectionRefused => {
            NavigationFailureReason::ConnectionRefused
        }
        engine::NavigationFailureReason::ConnectionReset => {
            NavigationFailureReason::ConnectionReset
        }
        engine::NavigationFailureReason::ConnectionTimedOut => {
            NavigationFailureReason::ConnectionTimedOut
        }
        engine::NavigationFailureReason::ConnectionFailed => {
            NavigationFailureReason::ConnectionFailed
        }
        engine::NavigationFailureReason::TlsFailed => NavigationFailureReason::TlsFailed,
        engine::NavigationFailureReason::Aborted => NavigationFailureReason::Aborted,
        engine::NavigationFailureReason::RedirectLoop => NavigationFailureReason::RedirectLoop,
        engine::NavigationFailureReason::Blocked => NavigationFailureReason::Blocked,
        engine::NavigationFailureReason::DownloadStarted => {
            NavigationFailureReason::DownloadStarted
        }
        engine::NavigationFailureReason::Failed => NavigationFailureReason::Failed,
    }
}
