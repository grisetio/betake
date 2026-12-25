use thiserror::Error;

use super::json::Json;

named!(ErrorClass {
    NavigationFailed => "navigation_failed",
    InvalidUrl => "invalid_url",
    NoTab => "no_tab",
    Timeout => "timeout",
    Stale => "stale",
    TargetMoved => "target_moved",
    FocusChanged => "focus_changed",
    FocusMoved => "focus_moved",
    DropdownClosed => "dropdown_closed",
    HighlightMoved => "highlight_moved",
    TargetCovered => "target_covered",
    ContentUnavailable => "content_unavailable",
    DocumentGone => "document_gone",
    Viewer => "viewer",
    UnsupportedCodec => "unsupported_codec",
    Unsupported => "unsupported",
});

named!(NavigationFailureReason {
    NameNotResolved => "name_not_resolved",
    ConnectionRefused => "connection_refused",
    ConnectionReset => "connection_reset",
    ConnectionTimedOut => "connection_timed_out",
    ConnectionFailed => "connection_failed",
    TlsFailed => "tls_failed",
    Aborted => "aborted",
    RedirectLoop => "redirect_loop",
    Blocked => "blocked",
    DownloadStarted => "download_started",
    Failed => "failed",
});

named!(ErrorCode {
    NotFound => "not_found",
    StaleRef => "stale_ref",
    BrowserPage => "browser_page",
    UnsupportedOperation => "unsupported_operation",
    InvalidTarget => "invalid_target",
    BrowserCrashed => "browser_crashed",
});

named!(FailureStage {
    TargetValidation => "target_validation",
    Transport => "transport",
});

named!(FailureCause {
    InvalidTarget => "invalid_target",
    EnginePageFailure => "engine_page_failure",
    EngineTransportFailure => "engine_transport_failure",
});

const STATUS_REASONS: &[(&str, NavigationFailureReason)] = &[
    (
        "NS_ERROR_UNKNOWN_HOST",
        NavigationFailureReason::NameNotResolved,
    ),
    (
        "NS_ERROR_UNKNOWN_PROXY_HOST",
        NavigationFailureReason::NameNotResolved,
    ),
    (
        "NS_ERROR_CONNECTION_REFUSED",
        NavigationFailureReason::ConnectionRefused,
    ),
    (
        "NS_ERROR_PROXY_CONNECTION_REFUSED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "NS_ERROR_NET_RESET",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "NS_ERROR_NET_INTERRUPT",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "NS_ERROR_NET_PARTIAL_TRANSFER",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "NS_ERROR_NET_TIMEOUT",
        NavigationFailureReason::ConnectionTimedOut,
    ),
    (
        "NS_ERROR_NET_TIMEOUT_EXTERNAL",
        NavigationFailureReason::ConnectionTimedOut,
    ),
    (
        "NS_ERROR_REDIRECT_LOOP",
        NavigationFailureReason::RedirectLoop,
    ),
    ("NS_BINDING_ABORTED", NavigationFailureReason::Aborted),
    (
        "NS_BINDING_RETARGETED",
        NavigationFailureReason::DownloadStarted,
    ),
    (
        "NS_ERROR_OFFLINE",
        NavigationFailureReason::ConnectionFailed,
    ),
];

const STATUS_PREFIXES: &[(&str, NavigationFailureReason)] = &[
    ("SSL_ERROR_", NavigationFailureReason::TlsFailed),
    ("SEC_ERROR_", NavigationFailureReason::TlsFailed),
    ("MOZILLA_PKIX_ERROR_", NavigationFailureReason::TlsFailed),
    ("NS_ERROR_SSL", NavigationFailureReason::TlsFailed),
    ("NS_ERROR_BLOCKED", NavigationFailureReason::Blocked),
    ("NS_ERROR_CSP", NavigationFailureReason::Blocked),
    ("NS_ERROR_MALWARE", NavigationFailureReason::Blocked),
    ("NS_ERROR_PHISHING", NavigationFailureReason::Blocked),
    ("NS_ERROR_UNWANTED", NavigationFailureReason::Blocked),
    ("NS_ERROR_HARMFUL", NavigationFailureReason::Blocked),
    ("NS_ERROR_TRACKING", NavigationFailureReason::Blocked),
    ("0x805a", NavigationFailureReason::TlsFailed),
    ("NS_ERROR_NET_", NavigationFailureReason::ConnectionFailed),
    ("NS_ERROR_PROXY_", NavigationFailureReason::ConnectionFailed),
];

pub fn navigation_reason(status: &str) -> NavigationFailureReason {
    let exact = STATUS_REASONS.iter().find(|(known, _)| *known == status);
    let prefixed = || {
        STATUS_PREFIXES
            .iter()
            .find(|(prefix, _)| status.starts_with(prefix))
    };
    exact
        .or_else(prefixed)
        .map_or(NavigationFailureReason::Failed, |(_, reason)| *reason)
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExtensionError {
    #[error("navigation failed: {}", .0.as_str())]
    NavigationFailed(NavigationFailureReason),
    #[error("the browser cannot load this URL")]
    InvalidUrl,
    #[error("tab was not found")]
    NoTab,
    #[error("the request ran out of time")]
    Timeout,
    #[error("element is detached")]
    Stale,
    #[error("the element moved before the input started; run look again")]
    TargetMoved,
    #[error("{}", focus_changed_detail(*.document))]
    FocusChanged { document: bool },
    #[error("focus moved off the field before the keys, so none were sent; run look again")]
    FocusMoved,
    #[error("the select's dropdown closed before the option was chosen")]
    DropdownClosed,
    #[error("the select's dropdown highlighted another option before Enter, so it was not sent")]
    HighlightMoved,
    #[error("the input point is covered by another element: {by}")]
    TargetCovered { by: String },
    #[error("this is a browser page, such as New Tab, that betake cannot read or drive")]
    ContentUnavailable,
    #[error("the page changed or closed before it could be read")]
    DocumentGone,
    #[error("the tab shows a document in the browser's viewer")]
    Viewer,
    #[error("the browser cannot encode this stream")]
    UnsupportedCodec,
    #[error("the browser's driver does not support this request")]
    Unsupported,
    #[error("the browser failed the request")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    NavigationFailed(NavigationFailureReason),
    DeadlineExpired,
    ViewerShown,
    DocumentGone,
    UnsupportedCodec,
    Failed {
        code: ErrorCode,
        detail: String,
    },
    DriverFailure {
        stage: FailureStage,
        cause: FailureCause,
        code: ErrorCode,
        detail: String,
    },
}

fn focus_changed_detail(document: bool) -> &'static str {
    if document {
        "the page changed during the keys, so the rest were not sent; run look again"
    } else {
        "focus left the page or frame during the keys, so the rest were not sent"
    }
}

fn covering(by: Option<&Json>) -> String {
    match by {
        None | Some(Json::Null) => "None".to_owned(),
        Some(Json::Bool(true)) => "True".to_owned(),
        Some(Json::Bool(false)) => "False".to_owned(),
        Some(Json::String(text)) => text.clone(),
        Some(other @ (Json::Number(_) | Json::Array(_) | Json::Object(_))) => other.to_text(),
    }
}

impl ExtensionError {
    pub fn decode(payload: &Json) -> Self {
        let Some(fields) = payload.as_object() else {
            return Self::Other(String::new());
        };
        let class = fields.text("class").unwrap_or_default();
        let Some(named) = ErrorClass::named(class) else {
            return Self::Other(class.to_owned());
        };
        match named {
            ErrorClass::NavigationFailed => Self::NavigationFailed(
                fields
                    .text("status")
                    .map_or(NavigationFailureReason::Failed, navigation_reason),
            ),
            ErrorClass::InvalidUrl => Self::InvalidUrl,
            ErrorClass::NoTab => Self::NoTab,
            ErrorClass::Timeout => Self::Timeout,
            ErrorClass::Stale => Self::Stale,
            ErrorClass::TargetMoved => Self::TargetMoved,
            ErrorClass::FocusChanged => Self::FocusChanged {
                document: fields.get("document").is_some_and(Json::is_truthy),
            },
            ErrorClass::FocusMoved => Self::FocusMoved,
            ErrorClass::DropdownClosed => Self::DropdownClosed,
            ErrorClass::HighlightMoved => Self::HighlightMoved,
            ErrorClass::TargetCovered => Self::TargetCovered {
                by: covering(fields.get("by")),
            },
            ErrorClass::ContentUnavailable => Self::ContentUnavailable,
            ErrorClass::DocumentGone => Self::DocumentGone,
            ErrorClass::Viewer => Self::Viewer,
            ErrorClass::UnsupportedCodec => Self::UnsupportedCodec,
            ErrorClass::Unsupported => Self::Unsupported,
        }
    }

    pub fn outcome(&self) -> Outcome {
        let detail = self.to_string();
        match self {
            Self::NavigationFailed(reason) => Outcome::NavigationFailed(*reason),
            Self::Timeout => Outcome::DeadlineExpired,
            Self::Viewer => Outcome::ViewerShown,
            Self::DocumentGone => Outcome::DocumentGone,
            Self::UnsupportedCodec => Outcome::UnsupportedCodec,
            Self::NoTab => failed(ErrorCode::NotFound, detail),
            Self::Stale | Self::TargetMoved | Self::FocusChanged { document: true } => {
                failed(ErrorCode::StaleRef, detail)
            }
            Self::ContentUnavailable => failed(ErrorCode::BrowserPage, detail),
            Self::Unsupported => failed(ErrorCode::UnsupportedOperation, detail),
            Self::InvalidUrl
            | Self::FocusChanged { document: false }
            | Self::FocusMoved
            | Self::DropdownClosed
            | Self::HighlightMoved
            | Self::TargetCovered { .. } => Outcome::DriverFailure {
                stage: FailureStage::TargetValidation,
                cause: FailureCause::InvalidTarget,
                code: ErrorCode::InvalidTarget,
                detail,
            },
            Self::Other(_) => Outcome::DriverFailure {
                stage: FailureStage::Transport,
                cause: FailureCause::EnginePageFailure,
                code: ErrorCode::BrowserCrashed,
                detail,
            },
        }
    }
}

fn failed(code: ErrorCode, detail: String) -> Outcome {
    Outcome::Failed { code, detail }
}

pub fn channel_lost() -> Outcome {
    Outcome::DriverFailure {
        stage: FailureStage::Transport,
        cause: FailureCause::EngineTransportFailure,
        code: ErrorCode::BrowserCrashed,
        detail: "the browser channel closed".to_owned(),
    }
}
