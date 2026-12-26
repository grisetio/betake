use std::io;

use betake_adapter_protocol::types::{LaunchFailed, LaunchFailureCause, NavigationFailureReason};
use betake_cdp::{Error as CdpError, ExecutableProblem};
use betake_lab_adapter::Failure;

const EXACT_REASONS: &[(&str, NavigationFailureReason)] = &[
    (
        "net::ERR_NAME_NOT_RESOLVED",
        NavigationFailureReason::NameNotResolved,
    ),
    (
        "net::ERR_NAME_RESOLUTION_FAILED",
        NavigationFailureReason::NameNotResolved,
    ),
    (
        "net::ERR_ICANN_NAME_COLLISION",
        NavigationFailureReason::NameNotResolved,
    ),
    (
        "net::ERR_CONNECTION_REFUSED",
        NavigationFailureReason::ConnectionRefused,
    ),
    (
        "net::ERR_CONNECTION_RESET",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_CONNECTION_CLOSED",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_CONNECTION_ABORTED",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_EMPTY_RESPONSE",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_INCOMPLETE_CHUNKED_ENCODING",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_SOCKET_NOT_CONNECTED",
        NavigationFailureReason::ConnectionReset,
    ),
    (
        "net::ERR_CONNECTION_TIMED_OUT",
        NavigationFailureReason::ConnectionTimedOut,
    ),
    (
        "net::ERR_TIMED_OUT",
        NavigationFailureReason::ConnectionTimedOut,
    ),
    (
        "net::ERR_CONNECTION_FAILED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_ADDRESS_UNREACHABLE",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_ADDRESS_INVALID",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_NETWORK_CHANGED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_INTERNET_DISCONNECTED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_PROXY_CONNECTION_FAILED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_TUNNEL_CONNECTION_FAILED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_SOCKS_CONNECTION_FAILED",
        NavigationFailureReason::ConnectionFailed,
    ),
    (
        "net::ERR_BAD_SSL_CLIENT_AUTH_CERT",
        NavigationFailureReason::TlsFailed,
    ),
    (
        "net::ERR_INSECURE_RESPONSE",
        NavigationFailureReason::TlsFailed,
    ),
    ("net::ERR_ABORTED", NavigationFailureReason::Aborted),
    (
        "net::ERR_TOO_MANY_REDIRECTS",
        NavigationFailureReason::RedirectLoop,
    ),
    ("net::ERR_UNSAFE_PORT", NavigationFailureReason::Blocked),
    ("net::ERR_UNSAFE_REDIRECT", NavigationFailureReason::Blocked),
    (
        "net::ERR_DISALLOWED_URL_SCHEME",
        NavigationFailureReason::Blocked,
    ),
];

const PREFIX_REASONS: &[(&str, NavigationFailureReason)] = &[
    ("net::ERR_DNS_", NavigationFailureReason::NameNotResolved),
    ("net::ERR_CERT_", NavigationFailureReason::TlsFailed),
    ("net::ERR_SSL_", NavigationFailureReason::TlsFailed),
    ("net::ERR_BLOCKED_", NavigationFailureReason::Blocked),
];

pub fn navigation_reason(error_text: &str) -> NavigationFailureReason {
    let exact = EXACT_REASONS.iter().find(|(known, _)| *known == error_text);
    let prefixed = || {
        PREFIX_REASONS
            .iter()
            .find(|(prefix, _)| error_text.starts_with(prefix))
    };
    exact
        .or_else(prefixed)
        .map_or(NavigationFailureReason::Failed, |(_, reason)| *reason)
}

pub fn launch_failed(error: CdpError) -> LaunchFailed {
    let detail = error.to_string();
    let cause = match error {
        CdpError::Executable {
            problem: ExecutableProblem::NotAFile,
            ..
        } => LaunchFailureCause::FileMissing,
        CdpError::Executable {
            problem: ExecutableProblem::NotAbsolute,
            ..
        } => LaunchFailureCause::OsError,
        CdpError::Launch(kind) => launch_io_cause(kind),
        CdpError::LabProxy { .. } => LaunchFailureCause::OsError,
        CdpError::Refused { .. }
        | CdpError::UnexpectedReply { .. }
        | CdpError::Unencodable { .. }
        | CdpError::Detached
        | CdpError::Disconnected(_) => LaunchFailureCause::Unclassified,
    };
    LaunchFailed { cause, detail }
}

fn launch_io_cause(kind: io::ErrorKind) -> LaunchFailureCause {
    if kind == io::ErrorKind::NotFound {
        LaunchFailureCause::FileMissing
    } else if kind == io::ErrorKind::PermissionDenied {
        LaunchFailureCause::PermissionDenied
    } else if kind == io::ErrorKind::ReadOnlyFilesystem {
        LaunchFailureCause::ReadOnlyFilesystem
    } else if kind == io::ErrorKind::StorageFull {
        LaunchFailureCause::NoSpace
    } else if kind == io::ErrorKind::OutOfMemory {
        LaunchFailureCause::ResourcesExhausted
    } else {
        LaunchFailureCause::OsError
    }
}

pub fn map_failure(error: CdpError) -> Failure {
    match error {
        CdpError::Detached => Failure::Gone,
        CdpError::Disconnected(_) => Failure::Stopped,
        CdpError::Refused { message, .. } if is_target_closed_message(&message) => Failure::Gone,
        CdpError::Executable { .. }
        | CdpError::Launch(_)
        | CdpError::LabProxy { .. }
        | CdpError::Refused { .. }
        | CdpError::UnexpectedReply { .. }
        | CdpError::Unencodable { .. } => Failure::Engine(error.to_string()),
    }
}

pub fn is_context_gone(error: &CdpError) -> bool {
    match error {
        CdpError::Detached => true,
        CdpError::Refused { message, .. } => {
            is_target_closed_message(message)
                || message.contains("Cannot find context")
                || message.contains("Execution context was destroyed")
                || message.contains("No frame for given id")
        }
        CdpError::Executable { .. }
        | CdpError::Launch(_)
        | CdpError::LabProxy { .. }
        | CdpError::UnexpectedReply { .. }
        | CdpError::Unencodable { .. }
        | CdpError::Disconnected(_) => false,
    }
}

const EVICTED_BODY: &str = "evicted from inspector cache";

pub fn is_body_evicted(error: &CdpError) -> bool {
    matches!(error, CdpError::Refused { message, .. } if message.contains(EVICTED_BODY))
}

pub fn is_refusal(error: &CdpError) -> bool {
    match error {
        CdpError::Refused { message, .. } => !is_target_closed_message(message),
        CdpError::Detached
        | CdpError::Disconnected(_)
        | CdpError::Executable { .. }
        | CdpError::Launch(_)
        | CdpError::LabProxy { .. }
        | CdpError::UnexpectedReply { .. }
        | CdpError::Unencodable { .. } => false,
    }
}

fn is_target_closed_message(message: &str) -> bool {
    message.contains("Target closed")
        || message.contains("Session closed")
        || message.contains("Session with given id not found")
        || message.contains("No target with given id")
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use betake_adapter_protocol::types::{LaunchFailureCause, NavigationFailureReason};
    use betake_cdp::{Error as CdpError, ExecutableProblem};

    use super::{launch_failed, navigation_reason};

    #[test]
    fn cdp_navigation_errors_map_to_protocol_reasons() {
        for (error_text, expected) in [
            (
                "net::ERR_NAME_NOT_RESOLVED",
                NavigationFailureReason::NameNotResolved,
            ),
            (
                "net::ERR_DNS_TIMED_OUT",
                NavigationFailureReason::NameNotResolved,
            ),
            (
                "net::ERR_CONNECTION_REFUSED",
                NavigationFailureReason::ConnectionRefused,
            ),
            (
                "net::ERR_CONNECTION_RESET",
                NavigationFailureReason::ConnectionReset,
            ),
            (
                "net::ERR_CONNECTION_TIMED_OUT",
                NavigationFailureReason::ConnectionTimedOut,
            ),
            (
                "net::ERR_PROXY_CONNECTION_FAILED",
                NavigationFailureReason::ConnectionFailed,
            ),
            (
                "net::ERR_CERT_AUTHORITY_INVALID",
                NavigationFailureReason::TlsFailed,
            ),
            (
                "net::ERR_SSL_PROTOCOL_ERROR",
                NavigationFailureReason::TlsFailed,
            ),
            ("net::ERR_ABORTED", NavigationFailureReason::Aborted),
            (
                "net::ERR_TOO_MANY_REDIRECTS",
                NavigationFailureReason::RedirectLoop,
            ),
            (
                "net::ERR_BLOCKED_BY_CLIENT",
                NavigationFailureReason::Blocked,
            ),
            ("net::ERR_INVALID_URL", NavigationFailureReason::Failed),
        ] {
            assert_eq!(navigation_reason(error_text), expected, "{error_text}");
        }
    }

    #[test]
    fn cdp_launch_errors_map_to_launch_failure_causes() {
        assert_eq!(
            launch_failed(CdpError::Executable {
                path: PathBuf::from("/missing"),
                problem: ExecutableProblem::NotAFile,
            })
            .cause,
            LaunchFailureCause::FileMissing
        );
        assert_eq!(
            launch_failed(CdpError::Launch(io::ErrorKind::PermissionDenied)).cause,
            LaunchFailureCause::PermissionDenied
        );
        assert_eq!(
            launch_failed(CdpError::Launch(io::ErrorKind::NotFound)).cause,
            LaunchFailureCause::FileMissing
        );
    }
}
