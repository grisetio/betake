use thiserror::Error;

use crate::challenge_kind::ChallengeKind;
use crate::error_code::ErrorCode;
use crate::time::UtcSecond;

const UNIDENTIFIED_VENDOR: &str = "unidentified";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SiteRefusal {
    #[error(
        "{site} {}; automated navigation reopens at {reopens_at}",
        cooling_cause(*.caused_by_this_load)
    )]
    CoolingDown {
        site: String,
        reopens_at: UtcSecond,
        caused_by_this_load: bool,
    },
    #[error(
        "{site} blocked this load and offers nothing to solve; \
         automated navigation reopens at {reopens_at}"
    )]
    Blocked { site: String, reopens_at: UtcSecond },
    #[error("sign in to {site} to read this page")]
    SignInRequired { site: String },
    #[error("{site} navigation pacing would outlast the request deadline")]
    PacingTimeout { site: String },
    #[error(
        "{} {kind} did not clear, needs a human; {site} reopens at {reopens_at}",
        vendor_name(.vendor)
    )]
    ChallengeNeedsHuman {
        vendor: Option<String>,
        kind: ChallengeKind,
        site: String,
        reopens_at: UtcSecond,
    },
}

impl SiteRefusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::CoolingDown { .. } => ErrorCode::SiteCoolingDown,
            Self::Blocked { .. } | Self::SignInRequired { .. } => ErrorCode::SiteBlocked,
            Self::PacingTimeout { .. } => ErrorCode::PacingTimeout,
            Self::ChallengeNeedsHuman { .. } => ErrorCode::ChallengeNeedsHuman,
        }
    }
}

fn cooling_cause(caused_by_this_load: bool) -> &'static str {
    if caused_by_this_load {
        "blocked or challenged this load"
    } else {
        "is cooling down after a block or challenge"
    }
}

fn vendor_name(vendor: &Option<String>) -> &str {
    vendor
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(UNIDENTIFIED_VENDOR)
}
