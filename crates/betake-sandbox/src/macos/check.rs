use std::ffi::OsString;
use std::io;
use std::process::Output;

use super::LAUNCHER;
use crate::SandboxedCommand;

const CHECK_PROFILE: &str = "(version 1)(allow default)(deny network*)";
const NO_OP: &str = "/usr/bin/true";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error("the lab sandbox cannot start: {LAUNCHER} is missing")]
    LauncherMissing,
    #[error("the lab sandbox cannot start: {LAUNCHER} did not run: {reason}")]
    LauncherDidNotRun { reason: String },
    #[error("the lab sandbox cannot start: {LAUNCHER} could not apply a profile: {reason}")]
    ProfileRefused { reason: String },
    #[error(
        "the lab sandbox cannot start: Seatbelt cannot deny the proxy port on this Mac's other addresses; use ProxyPortOnOtherAddresses::AcceptedOpen if the user accepts that"
    )]
    ProxyPortOpenOnOtherAddresses,
}

pub fn start_check() -> SandboxedCommand {
    SandboxedCommand::new(
        LAUNCHER,
        vec![
            OsString::from("-p"),
            OsString::from(CHECK_PROFILE),
            OsString::from(NO_OP),
        ],
    )
}

fn one_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub fn read_start_check(outcome: io::Result<Output>) -> Result<(), Unavailable> {
    match outcome {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(Unavailable::ProfileRefused {
            reason: one_line(&String::from_utf8_lossy(&output.stderr))
                .unwrap_or_else(|| output.status.to_string()),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Unavailable::LauncherMissing),
        Err(error) => Err(Unavailable::LauncherDidNotRun {
            reason: one_line(&error.to_string()).unwrap_or_else(|| error.kind().to_string()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use super::{Unavailable, read_start_check, start_check};

    fn exited(code: i32, stderr: &str) -> io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    #[test]
    fn the_check_applies_a_profile_to_a_program_that_does_nothing() {
        let check = start_check();
        assert_eq!(check.program().to_str(), Some("/usr/bin/sandbox-exec"));
        assert_eq!(
            check.arguments(),
            [
                "-p",
                "(version 1)(allow default)(deny network*)",
                "/usr/bin/true"
            ]
        );
        assert_eq!(read_start_check(exited(0, "")), Ok(()));
    }

    #[test]
    fn a_missing_launcher_is_reported_in_one_line() {
        let missing = read_start_check(Err(io::Error::from(io::ErrorKind::NotFound)));
        assert_eq!(missing, Err(Unavailable::LauncherMissing));
        assert_eq!(
            missing.map_err(|unavailable| unavailable.to_string()),
            Err("the lab sandbox cannot start: /usr/bin/sandbox-exec is missing".to_owned())
        );
    }

    #[test]
    fn a_launcher_that_cannot_apply_a_profile_is_reported_in_one_line() {
        let refused = read_start_check(exited(
            71,
            "\nsandbox-exec: sandbox_apply: Operation not permitted\nmore\n",
        ));
        assert_eq!(
            refused.map_err(|unavailable| unavailable.to_string()),
            Err("the lab sandbox cannot start: /usr/bin/sandbox-exec could not apply a profile: sandbox-exec: sandbox_apply: Operation not permitted".to_owned())
        );
        assert_eq!(
            read_start_check(exited(71, "")).map_err(|unavailable| unavailable.to_string()),
            Err("the lab sandbox cannot start: /usr/bin/sandbox-exec could not apply a profile: exit status: 71".to_owned())
        );
        let denied = read_start_check(Err(io::Error::from(io::ErrorKind::PermissionDenied)));
        assert_eq!(
            denied.map_err(|unavailable| unavailable.to_string()),
            Err("the lab sandbox cannot start: /usr/bin/sandbox-exec did not run: permission denied".to_owned())
        );
    }
}
