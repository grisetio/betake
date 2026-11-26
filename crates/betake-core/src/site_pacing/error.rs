use super::time::UnixSeconds;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PacingError {
    #[error(
        "{site} is cooling down after a block or challenge; automated navigation reopens at {reopens_at}"
    )]
    CoolingDown {
        site: String,
        reopens_at: UnixSeconds,
    },
    #[error("{site} blocked or challenged this load; automated navigation reopens at {reopens_at}")]
    CooledByThisLoad {
        site: String,
        reopens_at: UnixSeconds,
    },
    #[error(
        "{site} blocked this load and offers nothing to solve; automated navigation reopens at {reopens_at}"
    )]
    Blocked {
        site: String,
        reopens_at: UnixSeconds,
    },
    #[error("{site} navigation pacing would outlast the request deadline")]
    Timeout { site: String },
}

impl PacingError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::CoolingDown { .. } | Self::CooledByThisLoad { .. } => "site_cooling_down",
            Self::Blocked { .. } => "site_blocked",
            Self::Timeout { .. } => "pacing_timeout",
        }
    }
}
