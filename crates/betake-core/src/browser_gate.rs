use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};

use thiserror::Error;

use crate::error_code::ErrorCode;
use crate::launch_failure::LaunchFailureCause;

pub const SECURITY_RETRY_MINUTES: u32 = 60;
pub const SECURITY_TOLERANCE_DAYS: u32 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PauseReason {
    ExploitedInTheWild,
    ToleranceSpent,
}

impl PauseReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExploitedInTheWild => "exploited_in_the_wild",
            Self::ToleranceSpent => "tolerance_spent",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::ExploitedInTheWild, Self::ToleranceSpent]
            .into_iter()
            .find(|reason| reason.as_str() == text)
    }
}

impl fmt::Display for PauseReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExploitedInTheWild => {
                formatter.write_str("Mozilla reports a flaw it fixes as exploited in the wild")
            }
            Self::ToleranceSpent => write!(
                formatter,
                "the running build has been behind for {SECURITY_TOLERANCE_DAYS} days"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GateError {
    #[error("the browser is stopped; retry the request")]
    NotRunning,
    #[error("the browser is restarting; retry in about {retry_in_seconds} seconds")]
    Restarting { retry_in_seconds: NonZeroU64 },
    #[error(
        "the browser cannot start ({cause}, {failures} failed launches); \
         the user must fix this computer before browsing works"
    )]
    CannotStart {
        cause: LaunchFailureCause,
        failures: NonZeroU32,
    },
    #[error(
        "the browser cannot start ({cause}): {detail}; \
         the user must fix the add-ons BETAKE_ADDON_PATHS names before browsing works"
    )]
    AddonRefused {
        cause: LaunchFailureCause,
        detail: String,
    },
    #[error(
        "the browser is waiting for a security update to Firefox {newest} because {reason}; \
         retry in about {SECURITY_RETRY_MINUTES} minutes"
    )]
    SecurityUpdatePending { newest: String, reason: PauseReason },
    #[error("browser lifecycle transition conflicts with its current state")]
    TransitionConflict,
    #[error("the browser stopped or restarted during the request; re-observe before acting")]
    ChangedDuringRequest,
    #[error("a browser outside this broker's control is using the profile")]
    ProfileInUse,
    #[error("installation directory is missing, unsafe, or incompatible")]
    IdentityIncompatible,
    #[error("cookie-import rollback could not be verified; browser work is blocked")]
    ImportRecoveryRequired,
}

impl GateError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotRunning => ErrorCode::NotRunning,
            Self::Restarting { .. } => ErrorCode::BrowserUnavailable,
            Self::CannotStart { .. } | Self::AddonRefused { .. } => ErrorCode::BrowserCannotStart,
            Self::SecurityUpdatePending { .. } => ErrorCode::SecurityUpdatePending,
            Self::TransitionConflict | Self::ChangedDuringRequest => ErrorCode::BrowserStateChanged,
            Self::ProfileInUse => ErrorCode::ProfileInUse,
            Self::IdentityIncompatible => ErrorCode::IdentityIncompatible,
            Self::ImportRecoveryRequired => ErrorCode::ImportRecoveryRequired,
        }
    }
}
