use std::fmt;

use crate::value::{JsonString, Value};
use crate::wire_enum::wire_enum;

wire_enum! {
    pub enum StableErrorCode {
        BrowserCannotStart = "browser_cannot_start",
        BrowserCrashed = "browser_crashed",
        BrowserPage = "browser_page",
        BrowserStateChanged = "browser_state_changed",
        BrowserUnavailable = "browser_unavailable",
        ChallengeNeedsHuman = "challenge_needs_human",
        CoveredByModal = "covered_by_modal",
        IdentityIncompatible = "identity_incompatible",
        ImportRecoveryRequired = "import_recovery_required",
        IncompatibleProtocol = "incompatible_protocol",
        InvalidSession = "invalid_session",
        InvalidTarget = "invalid_target",
        JournalFailed = "journal_failed",
        NavigationFailed = "navigation_failed",
        NotFound = "not_found",
        NotRunning = "not_running",
        ObservationFailed = "observation_failed",
        OutputTooLarge = "output_too_large",
        PacingTimeout = "pacing_timeout",
        ProfileInUse = "profile_in_use",
        QueueTimeout = "queue_timeout",
        SecurityUpdatePending = "security_update_pending",
        SensitiveInput = "sensitive_input",
        SiteBlocked = "site_blocked",
        SiteCoolingDown = "site_cooling_down",
        StaleRef = "stale_ref",
        TabHandedOver = "tab_handed_over",
        TabLimitReached = "tab_limit_reached",
        UnknownOutcome = "unknown_outcome",
        UnsupportedOperation = "unsupported_operation",
        WaitTimeout = "wait_timeout",
        WrongTabKind = "wrong_tab_kind",
    }
}

wire_enum! {
    pub enum StableWarningCode {
        BrowserRestarted = "browser_restarted",
        HandoffViewFellBack = "handoff_view_fell_back",
        MachineIdentityChanged = "machine_identity_changed",
        MachineIdentitySetUp = "machine_identity_set_up",
        PopupClosedTabLimit = "popup_closed_tab_limit",
        SecurityUpdatePending = "security_update_pending",
        TabsReclaimed = "tabs_reclaimed",
    }
}

wire_enum! {
    pub enum UnstableErrorCode {
        ProtocolViolation = "protocol_violation",
        AuthenticationFailed = "authentication_failed",
        InvalidRequest = "invalid_request",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnrecognizedCode(JsonString);

impl UnrecognizedCode {
    pub fn text(&self) -> &JsonString {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    Stable(StableErrorCode),
    Unstable(UnstableErrorCode),
    Unrecognized(UnrecognizedCode),
}

impl ErrorCode {
    pub fn parse(text: &JsonString) -> Self {
        StableErrorCode::from_json(text).map_or_else(
            || {
                UnstableErrorCode::from_json(text).map_or_else(
                    || Self::Unrecognized(UnrecognizedCode(text.clone())),
                    Self::Unstable,
                )
            },
            Self::Stable,
        )
    }

    pub fn text(&self) -> JsonString {
        match self {
            Self::Stable(code) => JsonString::from(code.as_str()),
            Self::Unstable(code) => JsonString::from(code.as_str()),
            Self::Unrecognized(code) => code.0.clone(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Stable(_) | Self::Unstable(_) => false,
            Self::Unrecognized(code) => code.0.is_empty(),
        }
    }
}

impl From<StableErrorCode> for ErrorCode {
    fn from(code: StableErrorCode) -> Self {
        Self::Stable(code)
    }
}

impl From<UnstableErrorCode> for ErrorCode {
    fn from(code: UnstableErrorCode) -> Self {
        Self::Unstable(code)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text().fmt(formatter)
    }
}

impl From<&ErrorCode> for Value {
    fn from(code: &ErrorCode) -> Self {
        Self::String(code.text())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WarningCode {
    Stable(StableWarningCode),
    Unrecognized(UnrecognizedCode),
}

impl WarningCode {
    pub fn parse(text: &JsonString) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        Some(StableWarningCode::from_json(text).map_or_else(
            || Self::Unrecognized(UnrecognizedCode(text.clone())),
            Self::Stable,
        ))
    }

    pub fn text(&self) -> JsonString {
        match self {
            Self::Stable(code) => JsonString::from(code.as_str()),
            Self::Unrecognized(code) => code.0.clone(),
        }
    }
}

impl From<StableWarningCode> for WarningCode {
    fn from(code: StableWarningCode) -> Self {
        Self::Stable(code)
    }
}
