use std::num::NonZeroU64;

use betake_adapter_protocol::Operation;
use betake_adapter_protocol::types::{
    AdapterError, AddonRefused, DiagnosticStage, DriverFailure, ErrorCode, LaunchFailed,
    LaunchFailureCause, MachineSetupFailed, NavigationFailed, NavigationFailureReason,
    ObservationFailed, ObservationFailure, PlainFailure, SanitizedCause, Unexpected,
};
use betake_firefox::launch::{
    LaunchError, LaunchFailureCause as FirefoxLaunchCause, Refusal, classify_launch_failure,
};
use betake_firefox::lifecycle::LifecycleError;
use betake_firefox::wire::error::{
    self as engine, ExtensionError, FailureCause, FailureStage, Outcome,
};
use betake_page::Obstacle;
use betake_protocol::StableErrorCode;

use crate::channel::CallError;
use crate::extension_wire::WireError;

pub const UNEXPECTED_FAILURE_DETAIL: &str = "request failed unexpectedly";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Failure {
    #[error("the request was cancelled")]
    Cancelled,
    #[error("the request's deadline expired")]
    DeadlineExpired,
    #[error("the browser is not running")]
    NotRunning,
    #[error("the private browser is not running")]
    PrivateNotRunning,
    #[error("the private browser failed to start; retry in about {0} seconds")]
    PrivateUnavailable(NonZeroU64),
    #[error("the private browser could not open a jar")]
    JarNotOpened,
    #[error("the private profile lies inside the persistent one")]
    PrivateProfileInsidePersistent,
    #[error("the browser channel closed")]
    ChannelLost,
    #[error(transparent)]
    Extension(ExtensionError),
    #[error("the browser failed its liveness probe")]
    ProbeFailed,
    #[error("tab was not found")]
    TabNotFound,
    #[error("no dialog is open")]
    NoDialog,
    #[error("the tab ID is already in use")]
    TabIdInUse,
    #[error("the browser tab could not be created")]
    TabNotCreated,
    #[error("the browser described no tab")]
    TabNotDescribed,
    #[error("{detail}")]
    Launch {
        cause: LaunchFailureCause,
        detail: String,
    },
    #[error("{detail}")]
    AddonRefused {
        cause: LaunchFailureCause,
        detail: String,
    },
    #[error("{0}")]
    ProfileInUse(String),
    #[error("{0}")]
    IdentityIncompatible(String),
    #[error("{0}")]
    MachineSetup(String),
    #[error("{0}")]
    BrowserCrashed(String),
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
    #[error("the browser cannot encode this stream")]
    UnsupportedCodec,
    #[error("the encoder takes at least 100000 bit/s")]
    BitrateTooLow,
    #[error("an encoded stream already runs on this tab")]
    EncodedStreamRunning,
    #[error("no encoded stream runs on this tab")]
    NoEncodedStream,
    #[error("nothing in the tab took the paste")]
    NotPasted,
    #[error("{}", display_adapter_error(.0))]
    Page(AdapterError),
    #[error("{0}")]
    InvalidTarget(String),
    #[error(transparent)]
    Obstructed(Obstacle),
    #[error("element is detached")]
    Detached,
    #[error("{0}")]
    Unexpected(&'static str),
    #[error(transparent)]
    Wire(#[from] WireError),
}

fn display_adapter_error(error: &AdapterError) -> String {
    match error {
        AdapterError::Failed(failure) => failure.detail.clone(),
        AdapterError::DriverFailure(failure) => failure.detail.clone(),
        AdapterError::Covered(cover) => Obstacle::Cover(cover.clone()).to_string(),
        AdapterError::NavigationFailed(failure) => {
            format!(
                "navigation failed: {}",
                navigation_reason_name(failure.reason)
            )
        }
        AdapterError::LaunchFailed(failure) => failure.detail.clone(),
        AdapterError::AddonRefused(failure) => failure.detail.clone(),
        AdapterError::MachineSetupFailed(failure) => failure.detail.clone(),
        AdapterError::ObservationFailed(_) => "observation failed".to_owned(),
        AdapterError::UnsupportedCodec => "unsupported codec".to_owned(),
        AdapterError::ViewerShown => "a file viewer is shown".to_owned(),
        AdapterError::DeadlineExpired => "the request's deadline expired".to_owned(),
        AdapterError::Cancelled => "the request was cancelled".to_owned(),
        AdapterError::Unexpected(failure) => failure.detail.clone(),
    }
}

fn navigation_reason_name(reason: NavigationFailureReason) -> &'static str {
    match reason {
        NavigationFailureReason::NameNotResolved => "name_not_resolved",
        NavigationFailureReason::ConnectionRefused => "connection_refused",
        NavigationFailureReason::ConnectionReset => "connection_reset",
        NavigationFailureReason::ConnectionTimedOut => "connection_timed_out",
        NavigationFailureReason::ConnectionFailed => "connection_failed",
        NavigationFailureReason::TlsFailed => "tls_failed",
        NavigationFailureReason::Aborted => "aborted",
        NavigationFailureReason::RedirectLoop => "redirect_loop",
        NavigationFailureReason::Blocked => "blocked",
        NavigationFailureReason::DownloadStarted => "download_started",
        NavigationFailureReason::Failed => "failed",
    }
}

impl Failure {
    pub fn is_document_gone(&self) -> bool {
        matches!(self, Self::Extension(ExtensionError::DocumentGone))
    }

    pub fn answered_by_the_browser(&self) -> bool {
        matches!(self, Self::Extension(_) | Self::TabNotFound)
    }

    pub fn leaves_input_unknown(&self) -> bool {
        match AdapterError::from(self.clone()) {
            AdapterError::Failed(PlainFailure { code, .. })
            | AdapterError::DriverFailure(DriverFailure { code, .. }) => {
                code == ErrorCode::BrowserCrashed
            }
            AdapterError::Covered(_)
            | AdapterError::NavigationFailed(_)
            | AdapterError::LaunchFailed(_)
            | AdapterError::AddonRefused(_)
            | AdapterError::MachineSetupFailed(_) => false,
            AdapterError::ObservationFailed(_)
            | AdapterError::UnsupportedCodec
            | AdapterError::ViewerShown
            | AdapterError::DeadlineExpired
            | AdapterError::Cancelled
            | AdapterError::Unexpected(_) => true,
        }
    }

    pub fn launch(cause: LaunchFailureCause, detail: impl Into<String>) -> Self {
        Self::Launch {
            cause,
            detail: detail.into(),
        }
    }

    pub fn is_browser_crashed(&self) -> bool {
        match self {
            Self::NotRunning
            | Self::PrivateNotRunning
            | Self::JarNotOpened
            | Self::PrivateProfileInsidePersistent
            | Self::ChannelLost
            | Self::ProbeFailed
            | Self::TabNotCreated
            | Self::TabNotDescribed
            | Self::BrowserCrashed(_)
            | Self::ExitedWhileStarting
            | Self::StartLeftAProcess
            | Self::DidNotExit => true,
            Self::Extension(error) => matches!(
                error.outcome(),
                Outcome::Failed {
                    code: engine::ErrorCode::BrowserCrashed,
                    ..
                } | Outcome::DriverFailure {
                    code: engine::ErrorCode::BrowserCrashed,
                    ..
                }
            ),
            Self::Page(error) => matches!(
                error,
                AdapterError::Failed(PlainFailure {
                    code: ErrorCode::BrowserCrashed,
                    ..
                }) | AdapterError::DriverFailure(DriverFailure {
                    code: ErrorCode::BrowserCrashed,
                    ..
                })
            ),
            Self::Cancelled
            | Self::DeadlineExpired
            | Self::PrivateUnavailable(_)
            | Self::TabNotFound
            | Self::NoDialog
            | Self::TabIdInUse
            | Self::Launch { .. }
            | Self::AddonRefused { .. }
            | Self::ProfileInUse(_)
            | Self::IdentityIncompatible(_)
            | Self::MachineSetup(_)
            | Self::AlreadyStarted
            | Self::Unsupported(_)
            | Self::InvalidTarget(_)
            | Self::Obstructed(_)
            | Self::Detached
            | Self::UnsupportedCodec
            | Self::BitrateTooLow
            | Self::EncodedStreamRunning
            | Self::NoEncodedStream
            | Self::NotPasted
            | Self::Unexpected(_)
            | Self::Wire(_) => false,
        }
    }
}

pub fn launch_cause(cause: FirefoxLaunchCause) -> LaunchFailureCause {
    match cause {
        FirefoxLaunchCause::ReadOnlyFilesystem => LaunchFailureCause::ReadOnlyFilesystem,
        FirefoxLaunchCause::PermissionDenied => LaunchFailureCause::PermissionDenied,
        FirefoxLaunchCause::FileMissing => LaunchFailureCause::FileMissing,
        FirefoxLaunchCause::InvalidAddon => LaunchFailureCause::InvalidAddon,
        FirefoxLaunchCause::NoSpace => LaunchFailureCause::NoSpace,
        FirefoxLaunchCause::ResourcesExhausted => LaunchFailureCause::ResourcesExhausted,
        FirefoxLaunchCause::AddressInUse => LaunchFailureCause::AddressInUse,
        FirefoxLaunchCause::ProfileInUse => LaunchFailureCause::ProfileInUse,
        FirefoxLaunchCause::IdentityIncompatible => LaunchFailureCause::IdentityIncompatible,
        FirefoxLaunchCause::SecurityUpdatePending => LaunchFailureCause::SecurityUpdatePending,
        FirefoxLaunchCause::Timeout => LaunchFailureCause::Timeout,
        FirefoxLaunchCause::ExperimentUnavailable => LaunchFailureCause::ExperimentUnavailable,
        FirefoxLaunchCause::ExperimentsDisabled => LaunchFailureCause::ExperimentsDisabled,
        FirefoxLaunchCause::UpdaterEnabled => LaunchFailureCause::UpdaterEnabled,
        FirefoxLaunchCause::RemoteProtocolActive => LaunchFailureCause::RemoteProtocolActive,
        FirefoxLaunchCause::AutomationFlagged => LaunchFailureCause::AutomationFlagged,
        FirefoxLaunchCause::NotHeadless => LaunchFailureCause::NotHeadless,
        FirefoxLaunchCause::PatchManifestMismatch => LaunchFailureCause::PatchManifestMismatch,
        FirefoxLaunchCause::BrowserVersionMismatch => LaunchFailureCause::BrowserVersionMismatch,
        FirefoxLaunchCause::ChannelRefused => LaunchFailureCause::ChannelRefused,
        FirefoxLaunchCause::DriverProtocolIncompatible => {
            LaunchFailureCause::DriverProtocolIncompatible
        }
        FirefoxLaunchCause::OsError => LaunchFailureCause::OsError,
        FirefoxLaunchCause::Unclassified => LaunchFailureCause::Unclassified,
    }
}

pub fn from_launch_error(error: &LaunchError) -> Failure {
    match error {
        LaunchError::Check { cause, detail } => Failure::Launch {
            cause: launch_cause(*cause),
            detail: detail.clone(),
        },
        LaunchError::Refused { refusal, detail } => match refusal {
            Refusal::ProfileInUse => Failure::ProfileInUse(detail.clone()),
            Refusal::IdentityIncompatible => Failure::IdentityIncompatible(detail.clone()),
            Refusal::SecurityUpdatePending => Failure::Launch {
                cause: LaunchFailureCause::SecurityUpdatePending,
                detail: detail.clone(),
            },
        },
        LaunchError::TimedOut => Failure::Launch {
            cause: LaunchFailureCause::Timeout,
            detail: UNEXPECTED_FAILURE_DETAIL.to_owned(),
        },
        LaunchError::Addon(addon) => Failure::AddonRefused {
            cause: launch_cause(addon.cause()),
            detail: addon.to_string(),
        },
        LaunchError::Os(_) | LaunchError::OsAt { .. } | LaunchError::Failed { .. } => {
            let cause = classify_launch_failure(error);
            if cause == FirefoxLaunchCause::Unclassified {
                Failure::BrowserCrashed(UNEXPECTED_FAILURE_DETAIL.to_owned())
            } else {
                let detail = if cause == FirefoxLaunchCause::FileMissing {
                    error.to_string()
                } else {
                    UNEXPECTED_FAILURE_DETAIL.to_owned()
                };
                Failure::Launch {
                    cause: launch_cause(cause),
                    detail,
                }
            }
        }
    }
}

fn from_stable_code(code: StableErrorCode, detail: String) -> Failure {
    match code {
        StableErrorCode::ProfileInUse => Failure::ProfileInUse(detail),
        StableErrorCode::IdentityIncompatible => Failure::IdentityIncompatible(detail),
        StableErrorCode::SecurityUpdatePending => Failure::Launch {
            cause: LaunchFailureCause::SecurityUpdatePending,
            detail,
        },
        StableErrorCode::BrowserStateChanged => Failure::AlreadyStarted,
        StableErrorCode::BrowserCannotStart
        | StableErrorCode::BrowserCrashed
        | StableErrorCode::BrowserPage
        | StableErrorCode::BrowserUnavailable
        | StableErrorCode::ChallengeNeedsHuman
        | StableErrorCode::CoveredByModal
        | StableErrorCode::ImportRecoveryRequired
        | StableErrorCode::IncompatibleProtocol
        | StableErrorCode::InvalidSession
        | StableErrorCode::InvalidTarget
        | StableErrorCode::JournalFailed
        | StableErrorCode::NavigationFailed
        | StableErrorCode::NotFound
        | StableErrorCode::NotRunning
        | StableErrorCode::ObservationFailed
        | StableErrorCode::OutputTooLarge
        | StableErrorCode::PacingTimeout
        | StableErrorCode::QueueTimeout
        | StableErrorCode::SensitiveInput
        | StableErrorCode::SiteBlocked
        | StableErrorCode::SiteCoolingDown
        | StableErrorCode::StaleRef
        | StableErrorCode::TabHandedOver
        | StableErrorCode::TabLimitReached
        | StableErrorCode::UnknownOutcome
        | StableErrorCode::UnsupportedOperation
        | StableErrorCode::WaitTimeout
        | StableErrorCode::WrongTabKind => Failure::BrowserCrashed(detail),
    }
}

pub fn from_lifecycle_error(error: LifecycleError, abort: Option<Failure>) -> Failure {
    let code = error.code();
    match error {
        LifecycleError::AlreadyRunning => Failure::AlreadyStarted,
        LifecycleError::NotExited => Failure::DidNotExit,
        LifecycleError::LaunchNotExited(_) => Failure::StartLeftAProcess,
        LifecycleError::Launch(launch) => abort.unwrap_or_else(|| from_launch_error(&launch)),
        LifecycleError::Release(_) => from_stable_code(code, UNEXPECTED_FAILURE_DETAIL.to_owned()),
        LifecycleError::CloseFailed(_) | LifecycleError::Profile(_) => {
            from_stable_code(code, error.to_string())
        }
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
            Failure::Obstructed(Obstacle::Cover(cover)) => return Self::Covered(cover),
            Failure::Launch { cause, .. } => {
                return Self::LaunchFailed(LaunchFailed { cause, detail });
            }
            Failure::AddonRefused { cause, .. } => {
                return Self::AddonRefused(AddonRefused { cause, detail });
            }
            Failure::MachineSetup(_) => {
                return Self::MachineSetupFailed(MachineSetupFailed { detail });
            }
            Failure::PrivateUnavailable(_) => {
                return Self::Unexpected(Unexpected {
                    detail: "browser_unavailable".to_owned(),
                });
            }
            Failure::AlreadyStarted | Failure::Wire(_) => {
                return Self::Unexpected(Unexpected { detail });
            }
            Failure::Page(error) => return error,
            Failure::InvalidTarget(_)
            | Failure::Obstructed(
                Obstacle::Outside | Obstacle::Through | Obstacle::Beside | Obstacle::Undescribed,
            ) => {
                return Self::DriverFailure(DriverFailure {
                    stage: DiagnosticStage::TargetValidation,
                    cause: SanitizedCause::InvalidTarget,
                    code: ErrorCode::InvalidTarget,
                    detail,
                });
            }
            Failure::Unexpected(_) => return Self::Unexpected(Unexpected { detail }),
            Failure::UnsupportedCodec => return Self::UnsupportedCodec,
            Failure::BitrateTooLow => ErrorCode::UnsupportedOperation,
            Failure::EncodedStreamRunning | Failure::NoEncodedStream | Failure::NotPasted => {
                ErrorCode::InvalidTarget
            }
            Failure::Detached => ErrorCode::StaleRef,
            Failure::ProfileInUse(_) => ErrorCode::ProfileInUse,
            Failure::IdentityIncompatible(_) => ErrorCode::IdentityIncompatible,
            Failure::NotRunning
            | Failure::PrivateNotRunning
            | Failure::JarNotOpened
            | Failure::PrivateProfileInsidePersistent
            | Failure::ProbeFailed
            | Failure::TabNotCreated
            | Failure::TabNotDescribed
            | Failure::BrowserCrashed(_)
            | Failure::ExitedWhileStarting
            | Failure::StartLeftAProcess
            | Failure::DidNotExit => ErrorCode::BrowserCrashed,
            Failure::TabNotFound | Failure::NoDialog => ErrorCode::NotFound,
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
        Outcome::DocumentGone => AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::AccessibilityCapture,
        }),
        Outcome::UnsupportedCodec => AdapterError::UnsupportedCodec,
        Outcome::Covered(cover) => AdapterError::Covered(cover),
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

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use betake_adapter_protocol::types::{
        AdapterError, AddonRefused, LaunchFailed, LaunchFailureCause,
    };
    use betake_firefox::launch::{AddonError, LaunchError};

    use super::{Failure, UNEXPECTED_FAILURE_DETAIL, from_launch_error};

    #[test]
    fn missing_file_launch_errors_name_the_missing_path() {
        let missing = PathBuf::from("/tmp/betake-missing/.app.lock");
        let error = LaunchError::OsAt {
            path: missing.clone(),
            source: io::Error::from(io::ErrorKind::NotFound),
        };
        let failure = from_launch_error(&error);
        let AdapterError::LaunchFailed(LaunchFailed { cause, detail }) =
            AdapterError::from(failure)
        else {
            panic!("expected launch_failed");
        };
        assert_eq!(cause, LaunchFailureCause::FileMissing);
        assert!(
            detail.contains(&missing.display().to_string()),
            "detail lacked missing path: {detail}"
        );
        assert_ne!(detail, UNEXPECTED_FAILURE_DETAIL);
    }

    #[test]
    fn a_refused_add_on_is_sent_as_addon_refused_with_its_cause() {
        let missing = PathBuf::from("/tmp/missing-addon");
        let error = LaunchError::Addon(AddonError::Missing(missing));
        let AdapterError::AddonRefused(AddonRefused { cause, detail }) =
            AdapterError::from(from_launch_error(&error))
        else {
            panic!("expected addon_refused");
        };
        assert_eq!(cause, LaunchFailureCause::FileMissing);
        assert_eq!(detail, "the add-on at /tmp/missing-addon is missing");

        let shared = LaunchError::Addon(AddonError::SharedId {
            id: "one@a.invalid".to_owned(),
            first: PathBuf::from("/addons/a"),
            second: PathBuf::from("/addons/b"),
        });
        let Failure::AddonRefused { cause, .. } = from_launch_error(&shared) else {
            panic!("expected an add-on refusal");
        };
        assert_eq!(cause, LaunchFailureCause::InvalidAddon);
    }
}
