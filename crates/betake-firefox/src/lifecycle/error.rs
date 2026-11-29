use std::io;

use betake_profile_guard::{ProfileGuardError, ReleaseError};
use betake_protocol::StableErrorCode;

use crate::launch::{LaunchError, Refusal};

#[derive(Debug, thiserror::Error)]
pub enum LifecycleError {
    #[error("firefox driver is already started")]
    AlreadyRunning,
    #[error("the browser process did not exit; its profile is still in use")]
    NotExited,
    #[error("the browser failed to start and its process did not exit")]
    LaunchNotExited(#[source] LaunchError),
    #[error("the browser failed to close")]
    CloseFailed(#[source] io::Error),
    #[error(transparent)]
    Profile(#[from] ProfileGuardError),
    #[error(transparent)]
    Release(ReleaseError),
    #[error(transparent)]
    Launch(LaunchError),
}

impl LifecycleError {
    #[must_use]
    pub const fn code(&self) -> StableErrorCode {
        match self {
            Self::AlreadyRunning => StableErrorCode::BrowserStateChanged,
            Self::NotExited
            | Self::LaunchNotExited(_)
            | Self::CloseFailed(_)
            | Self::Release(_) => StableErrorCode::BrowserCrashed,
            Self::Profile(ProfileGuardError::ProfileInUse | ProfileGuardError::OutsideBrowser)
            | Self::Launch(LaunchError::Refused {
                refusal: Refusal::ProfileInUse,
                ..
            }) => StableErrorCode::ProfileInUse,
            Self::Launch(LaunchError::Refused {
                refusal: Refusal::IdentityIncompatible,
                ..
            }) => StableErrorCode::IdentityIncompatible,
            Self::Launch(LaunchError::Refused {
                refusal: Refusal::SecurityUpdatePending,
                ..
            }) => StableErrorCode::SecurityUpdatePending,
            Self::Launch(
                LaunchError::Check { .. }
                | LaunchError::TimedOut
                | LaunchError::Os(_)
                | LaunchError::OsAt { .. }
                | LaunchError::Failed { .. },
            ) => StableErrorCode::BrowserCrashed,
            Self::Launch(LaunchError::Addon(_)) => StableErrorCode::BrowserCannotStart,
        }
    }
}
