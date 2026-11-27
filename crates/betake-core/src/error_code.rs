use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    AuthenticationFailed,
    BrowserCannotStart,
    BrowserCrashed,
    BrowserPage,
    BrowserStateChanged,
    BrowserUnavailable,
    ChallengeNeedsHuman,
    CoveredByModal,
    IdentityIncompatible,
    ImportRecoveryRequired,
    IncompatibleProtocol,
    InvalidSession,
    InvalidTarget,
    JournalFailed,
    NavigationFailed,
    NotFound,
    NotRunning,
    ObservationFailed,
    OutputTooLarge,
    PacingTimeout,
    ProfileInUse,
    ProtocolViolation,
    QueueTimeout,
    SecurityUpdatePending,
    SensitiveInput,
    SiteBlocked,
    SiteCoolingDown,
    StaleRef,
    TabHandedOver,
    TabLimitReached,
    UnknownOutcome,
    UnsupportedOperation,
    WaitTimeout,
    WrongTabKind,
}

impl ErrorCode {
    pub const ALL: [Self; 34] = [
        Self::AuthenticationFailed,
        Self::BrowserCannotStart,
        Self::BrowserCrashed,
        Self::BrowserPage,
        Self::BrowserStateChanged,
        Self::BrowserUnavailable,
        Self::ChallengeNeedsHuman,
        Self::CoveredByModal,
        Self::IdentityIncompatible,
        Self::ImportRecoveryRequired,
        Self::IncompatibleProtocol,
        Self::InvalidSession,
        Self::InvalidTarget,
        Self::JournalFailed,
        Self::NavigationFailed,
        Self::NotFound,
        Self::NotRunning,
        Self::ObservationFailed,
        Self::OutputTooLarge,
        Self::PacingTimeout,
        Self::ProfileInUse,
        Self::ProtocolViolation,
        Self::QueueTimeout,
        Self::SecurityUpdatePending,
        Self::SensitiveInput,
        Self::SiteBlocked,
        Self::SiteCoolingDown,
        Self::StaleRef,
        Self::TabHandedOver,
        Self::TabLimitReached,
        Self::UnknownOutcome,
        Self::UnsupportedOperation,
        Self::WaitTimeout,
        Self::WrongTabKind,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthenticationFailed => "authentication_failed",
            Self::BrowserCannotStart => "browser_cannot_start",
            Self::BrowserCrashed => "browser_crashed",
            Self::BrowserPage => "browser_page",
            Self::BrowserStateChanged => "browser_state_changed",
            Self::BrowserUnavailable => "browser_unavailable",
            Self::ChallengeNeedsHuman => "challenge_needs_human",
            Self::CoveredByModal => "covered_by_modal",
            Self::IdentityIncompatible => "identity_incompatible",
            Self::ImportRecoveryRequired => "import_recovery_required",
            Self::IncompatibleProtocol => "incompatible_protocol",
            Self::InvalidSession => "invalid_session",
            Self::InvalidTarget => "invalid_target",
            Self::JournalFailed => "journal_failed",
            Self::NavigationFailed => "navigation_failed",
            Self::NotFound => "not_found",
            Self::NotRunning => "not_running",
            Self::ObservationFailed => "observation_failed",
            Self::OutputTooLarge => "output_too_large",
            Self::PacingTimeout => "pacing_timeout",
            Self::ProfileInUse => "profile_in_use",
            Self::ProtocolViolation => "protocol_violation",
            Self::QueueTimeout => "queue_timeout",
            Self::SecurityUpdatePending => "security_update_pending",
            Self::SensitiveInput => "sensitive_input",
            Self::SiteBlocked => "site_blocked",
            Self::SiteCoolingDown => "site_cooling_down",
            Self::StaleRef => "stale_ref",
            Self::TabHandedOver => "tab_handed_over",
            Self::TabLimitReached => "tab_limit_reached",
            Self::UnknownOutcome => "unknown_outcome",
            Self::UnsupportedOperation => "unsupported_operation",
            Self::WaitTimeout => "wait_timeout",
            Self::WrongTabKind => "wrong_tab_kind",
        }
    }
}

pub trait Coded {
    fn code(&self) -> ErrorCode;
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
