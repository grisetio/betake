use std::fmt;

use thiserror::Error;

use crate::error_code::ErrorCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavigationFailureReason {
    NameNotResolved,
    ConnectionRefused,
    ConnectionReset,
    ConnectionTimedOut,
    ConnectionFailed,
    TlsFailed,
    Aborted,
    RedirectLoop,
    Blocked,
    DownloadStarted,
    Failed,
}

impl NavigationFailureReason {
    pub const ALL: [Self; 11] = [
        Self::NameNotResolved,
        Self::ConnectionRefused,
        Self::ConnectionReset,
        Self::ConnectionTimedOut,
        Self::ConnectionFailed,
        Self::TlsFailed,
        Self::Aborted,
        Self::RedirectLoop,
        Self::Blocked,
        Self::DownloadStarted,
        Self::Failed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NameNotResolved => "name_not_resolved",
            Self::ConnectionRefused => "connection_refused",
            Self::ConnectionReset => "connection_reset",
            Self::ConnectionTimedOut => "connection_timed_out",
            Self::ConnectionFailed => "connection_failed",
            Self::TlsFailed => "tls_failed",
            Self::Aborted => "aborted",
            Self::RedirectLoop => "redirect_loop",
            Self::Blocked => "blocked",
            Self::DownloadStarted => "download_started",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == text)
    }
}

impl fmt::Display for NavigationFailureReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PageError {
    #[error("this is a browser page, such as New Tab, that betake cannot read or drive")]
    BrowserPage,
    #[error("ref is stale")]
    StaleRef,
    #[error("browser driver returned an invalid element inspection")]
    InvalidInspection,
    #[error("inspection of sensitive input is not allowed")]
    SensitiveInspection,
    #[error("files holding betake's own state cannot be uploaded")]
    ProtectedUpload,
    #[error("navigation failed: {reason}")]
    NavigationFailed { reason: NavigationFailureReason },
    #[error("{target} is covered by the modal: {notice}")]
    CoveredByModal { target: String, notice: String },
    #[error("no dialog is open")]
    NoDialogOpen,
    #[error("only a prompt dialog takes text")]
    TextForPromptOnly,
}

impl PageError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::BrowserPage => ErrorCode::BrowserPage,
            Self::StaleRef => ErrorCode::StaleRef,
            Self::InvalidInspection => ErrorCode::ObservationFailed,
            Self::SensitiveInspection | Self::ProtectedUpload => ErrorCode::SensitiveInput,
            Self::NavigationFailed { .. } => ErrorCode::NavigationFailed,
            Self::CoveredByModal { .. } => ErrorCode::CoveredByModal,
            Self::NoDialogOpen => ErrorCode::NotFound,
            Self::TextForPromptOnly => ErrorCode::InvalidTarget,
        }
    }
}
