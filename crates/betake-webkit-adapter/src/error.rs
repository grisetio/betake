use std::io;

use betake_adapter_protocol::types::{LaunchFailed, LaunchFailureCause, NavigationFailureReason};
use betake_lab_adapter::Failure;
use betake_webkit::{Error as WebKitError, ExecutableProblem};

pub fn navigation_reason(error_text: &str) -> NavigationFailureReason {
    let lower = error_text.to_ascii_lowercase();
    if lower.contains("connection refused") {
        NavigationFailureReason::ConnectionRefused
    } else if lower.contains("cannot resolve")
        || lower.contains("error resolving")
        || lower.contains("failed to resolve")
        || lower.contains("name or service not known")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("no address associated with hostname")
        || lower.contains("dns")
    {
        NavigationFailureReason::NameNotResolved
    } else if lower.contains("connection reset")
        || lower.contains("connection terminated unexpectedly")
        || lower.contains("unexpected end of stream")
        || lower.contains("broken pipe")
        || lower.contains("connection closed")
    {
        NavigationFailureReason::ConnectionReset
    } else if lower.contains("timed out") || lower.contains("timeout") {
        NavigationFailureReason::ConnectionTimedOut
    } else if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("peer_failed_verification")
    {
        NavigationFailureReason::TlsFailed
    } else if lower.contains("too many redirects") || lower.contains("redirect loop") {
        NavigationFailureReason::RedirectLoop
    } else if lower.contains("cancelled")
        || lower.contains("canceled")
        || lower.contains("aborted")
        || lower.contains("frame load interrupted")
    {
        NavigationFailureReason::Aborted
    } else if lower.contains("blocked")
        || lower.contains("not allowed to load")
        || lower.contains("disallowed")
        || lower.contains("restricted port")
        || lower.contains("forbidden")
        || lower.contains("403")
    {
        NavigationFailureReason::Blocked
    } else if lower.contains("could not connect")
        || lower.contains("failed to connect")
        || lower.contains("network is unreachable")
        || lower.contains("no route to host")
        || lower.contains("proxy")
        || lower.contains("connection failed")
    {
        NavigationFailureReason::ConnectionFailed
    } else {
        NavigationFailureReason::Failed
    }
}

pub fn launch_failed(error: WebKitError) -> LaunchFailed {
    let detail = error.to_string();
    let cause = match error {
        WebKitError::Executable {
            problem: ExecutableProblem::NotAFile,
            ..
        } => LaunchFailureCause::FileMissing,
        WebKitError::Executable {
            problem: ExecutableProblem::NotAbsolute,
            ..
        } => LaunchFailureCause::OsError,
        WebKitError::Launch(kind) => launch_io_cause(kind),
        WebKitError::Refused { .. }
        | WebKitError::UnexpectedReply { .. }
        | WebKitError::Unencodable { .. }
        | WebKitError::Detached
        | WebKitError::NoTarget
        | WebKitError::TargetDestroyed { .. }
        | WebKitError::Disconnected(_) => LaunchFailureCause::Unclassified,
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

pub fn map_failure(error: WebKitError) -> Failure {
    match error {
        WebKitError::Detached | WebKitError::NoTarget | WebKitError::TargetDestroyed { .. } => {
            Failure::Gone
        }
        WebKitError::Disconnected(_) => Failure::Stopped,
        WebKitError::Refused { message, .. } if is_target_closed_message(&message) => Failure::Gone,
        WebKitError::Executable { .. }
        | WebKitError::Launch(_)
        | WebKitError::Refused { .. }
        | WebKitError::UnexpectedReply { .. }
        | WebKitError::Unencodable { .. } => Failure::Engine(error.to_string()),
    }
}

pub fn is_context_gone(error: &WebKitError) -> bool {
    match error {
        WebKitError::Detached | WebKitError::NoTarget | WebKitError::TargetDestroyed { .. } => true,
        WebKitError::Refused { message, .. } => {
            is_target_closed_message(message)
                || message.contains("Execution context")
                || message.contains("Cannot find context")
                || message.contains("Missing injected script")
                || message.contains("Could not find object")
                || message.contains("No frame for given id")
                || message.contains("Object has too long reference chain")
        }
        WebKitError::Executable { .. }
        | WebKitError::Launch(_)
        | WebKitError::UnexpectedReply { .. }
        | WebKitError::Unencodable { .. }
        | WebKitError::Disconnected(_) => false,
    }
}

pub fn is_refusal(error: &WebKitError) -> bool {
    match error {
        WebKitError::Refused { message, .. } => !is_target_closed_message(message),
        WebKitError::Detached
        | WebKitError::NoTarget
        | WebKitError::TargetDestroyed { .. }
        | WebKitError::Disconnected(_)
        | WebKitError::Executable { .. }
        | WebKitError::Launch(_)
        | WebKitError::UnexpectedReply { .. }
        | WebKitError::Unencodable { .. } => false,
    }
}

fn is_target_closed_message(message: &str) -> bool {
    message.contains("Target closed")
        || message.contains("Target destroyed")
        || message.contains("Page closed")
        || message.contains("No target with given id")
        || message.contains("Missing target")
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use betake_adapter_protocol::types::{LaunchFailureCause, NavigationFailureReason};
    use betake_webkit::{Error as WebKitError, ExecutableProblem};

    use super::{launch_failed, navigation_reason};

    #[test]
    fn webkit_navigation_errors_map_to_protocol_reasons() {
        for (error_text, expected) in [
            (
                "Could not connect to 127.0.0.1: Connection refused",
                NavigationFailureReason::ConnectionRefused,
            ),
            (
                "Error resolving \"missing.invalid\": Name or service not known",
                NavigationFailureReason::NameNotResolved,
            ),
            (
                "Connection terminated unexpectedly",
                NavigationFailureReason::ConnectionReset,
            ),
            (
                "Socket I/O timed out",
                NavigationFailureReason::ConnectionTimedOut,
            ),
            (
                "Unacceptable TLS certificate",
                NavigationFailureReason::TlsFailed,
            ),
            ("Too many redirects", NavigationFailureReason::RedirectLoop),
            ("Load request cancelled", NavigationFailureReason::Aborted),
            (
                "Not allowed to load restricted port",
                NavigationFailureReason::Blocked,
            ),
            (
                "Could not connect to proxy server",
                NavigationFailureReason::ConnectionFailed,
            ),
            ("Unsupported URL", NavigationFailureReason::Failed),
        ] {
            assert_eq!(navigation_reason(error_text), expected, "{error_text}");
        }
    }

    #[test]
    fn webkit_launch_errors_map_to_launch_failure_causes() {
        assert_eq!(
            launch_failed(WebKitError::Executable {
                path: PathBuf::from("/missing"),
                problem: ExecutableProblem::NotAFile,
            })
            .cause,
            LaunchFailureCause::FileMissing
        );
        assert_eq!(
            launch_failed(WebKitError::Launch(io::ErrorKind::PermissionDenied)).cause,
            LaunchFailureCause::PermissionDenied
        );
        assert_eq!(
            launch_failed(WebKitError::Launch(io::ErrorKind::NotFound)).cause,
            LaunchFailureCause::FileMissing
        );
    }
}
