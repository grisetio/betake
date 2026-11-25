use crate::input::ObservationFailure;

pub const PAGE_NOT_OBSERVABLE_DETAIL: &str = "the page could not be observed";
pub const BROWSER_PAGE_DETAIL: &str =
    "this is a browser page, such as New Tab, that betake cannot read or drive";
pub const VIEWER_DETAIL: &str =
    "the tab shows a PDF in the browser's viewer; use betake read, betake look or betake save";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    ObservationFailed,
    BrowserCrashed,
    BrowserPage,
    BrowserStateChanged,
    StaleRef,
    NotFound,
    OutputTooLarge,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObservationFailed => "observation_failed",
            Self::BrowserCrashed => "browser_crashed",
            Self::BrowserPage => "browser_page",
            Self::BrowserStateChanged => "browser_state_changed",
            Self::StaleRef => "stale_ref",
            Self::NotFound => "not_found",
            Self::OutputTooLarge => "output_too_large",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ObservationError {
    #[error("captured observation data was malformed")]
    MalformedCapture,
    #[error("captured observation matches were malformed")]
    MalformedMatches,
    #[error("observation adapter failed")]
    AdapterFailed,
    #[error("{}", PAGE_NOT_OBSERVABLE_DETAIL)]
    NotObservable,
    #[error("{}", VIEWER_DETAIL)]
    FileViewer,
    #[error("browser observation failed")]
    BrowserCrashed,
    #[error("{}", BROWSER_PAGE_DETAIL)]
    BrowserPage,
    #[error("ref is stale")]
    StaleRef,
    #[error("ref was not found")]
    RefNotFound,
    #[error("browser state changed during observation")]
    StateChanged,
    #[error("observation output exceeds the full-output limit")]
    OutputTooLarge,
}

impl ObservationError {
    pub fn code(self) -> ErrorCode {
        match self {
            Self::MalformedCapture
            | Self::MalformedMatches
            | Self::AdapterFailed
            | Self::NotObservable
            | Self::FileViewer => ErrorCode::ObservationFailed,
            Self::BrowserCrashed => ErrorCode::BrowserCrashed,
            Self::BrowserPage => ErrorCode::BrowserPage,
            Self::StaleRef => ErrorCode::StaleRef,
            Self::RefNotFound => ErrorCode::NotFound,
            Self::StateChanged => ErrorCode::BrowserStateChanged,
            Self::OutputTooLarge => ErrorCode::OutputTooLarge,
        }
    }
}

impl From<ObservationFailure> for ObservationError {
    fn from(failure: ObservationFailure) -> Self {
        match failure {
            ObservationFailure::Transport => Self::BrowserCrashed,
            ObservationFailure::AccessibilityCapture => Self::NotObservable,
            ObservationFailure::MalformedCapture => Self::MalformedCapture,
            ObservationFailure::TargetDetached => Self::StaleRef,
            ObservationFailure::BrowserPage => Self::BrowserPage,
            ObservationFailure::FileViewer => Self::FileViewer,
        }
    }
}
