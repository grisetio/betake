use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::process::Output;

use super::{SandboxPath, SeccompFilter, behind_the_walls};
use crate::SandboxedCommand;

const NAMESPACE_WORDS: [&str; 2] = ["namespace", "uid map"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error("the lab sandbox cannot start: bubblewrap is missing: {reason}")]
    LauncherMissing { reason: String },
    #[error("the lab sandbox cannot start: bubblewrap did not run: {reason}")]
    LauncherDidNotRun { reason: String },
    #[error(
        "the lab sandbox cannot start: this host forbids unprivileged user namespaces: {reason}"
    )]
    UserNamespacesForbidden { reason: String },
    #[error("the lab sandbox cannot start: {reason}")]
    Refused { reason: String },
}

pub fn start_check<'a>(launcher: &SandboxPath, filter: &'a SeccompFilter) -> SandboxedCommand<'a> {
    let mut inside = ["--ro-bind", "/", "/", "--"].map(OsString::from).to_vec();
    inside.extend([launcher.as_os_str().to_owned(), OsString::from("--version")]);
    behind_the_walls(launcher, filter, inside, Vec::new())
}

fn one_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub fn read_start_check(
    launcher: &SandboxPath,
    outcome: io::Result<Output>,
) -> Result<(), Unavailable> {
    let output = match outcome {
        Ok(output) if output.status.success() => return Ok(()),
        Ok(output) => output,
        Err(error) => {
            let reason = format!(
                "{}: {}",
                launcher.as_path().display(),
                one_line(&error.to_string()).unwrap_or_else(|| error.kind().to_string())
            );
            let kind = error.kind();
            return Err(
                if kind == ErrorKind::NotFound || kind == ErrorKind::PermissionDenied {
                    Unavailable::LauncherMissing { reason }
                } else {
                    Unavailable::LauncherDidNotRun { reason }
                },
            );
        }
    };
    let reason = one_line(&String::from_utf8_lossy(&output.stderr))
        .unwrap_or_else(|| output.status.to_string());
    let about_namespaces = NAMESPACE_WORDS
        .iter()
        .any(|word| reason.to_ascii_lowercase().contains(word));
    Err(if about_namespaces {
        Unavailable::UserNamespacesForbidden { reason }
    } else {
        Unavailable::Refused { reason }
    })
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use super::{Unavailable, read_start_check, start_check};
    use crate::Descriptor;
    use crate::linux::{SandboxPath, SeccompFilter};

    const LAUNCHER: &str = "/nix/store/bubblewrap/bin/bwrap";

    fn exited(code: i32, stderr: &str) -> io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    fn read(outcome: io::Result<Output>) -> Result<(), Unavailable> {
        read_start_check(&SandboxPath::new(LAUNCHER).unwrap(), outcome)
    }

    fn line(outcome: io::Result<Output>) -> String {
        read(outcome).unwrap_err().to_string()
    }

    #[test]
    fn the_check_builds_every_wall_around_a_program_that_does_nothing() {
        let filter = SeccompFilter::unchecked();
        let check = start_check(&SandboxPath::new(LAUNCHER).unwrap(), &filter);
        assert_eq!(check.program().to_str(), Some(LAUNCHER));
        assert_eq!(
            check.arguments(),
            [
                "--unshare-user",
                "--unshare-pid",
                "--unshare-net",
                "--unshare-ipc",
                "--unshare-uts",
                "--unshare-cgroup",
                "--hostname",
                "betake-lab",
                "--die-with-parent",
                "--new-session",
                "--cap-drop",
                "ALL",
                "--clearenv",
                "--seccomp",
                "9",
                "--ro-bind",
                "/",
                "/",
                "--",
                LAUNCHER,
                "--version",
            ]
        );
        let [(9, Descriptor::ReadFromStart(passed))] = check.descriptors() else {
            panic!("{:?}", check.descriptors());
        };
        assert_eq!(passed.as_raw_fd(), filter.as_fd().as_raw_fd());
        assert_eq!(read(exited(0, "")), Ok(()));
    }

    #[test]
    fn a_host_without_unprivileged_user_namespaces_is_named_in_one_line() {
        let forbidden = exited(
            1,
            "bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces. On e.g. debian this can be enabled with 'sysctl kernel.unprivileged_userns_clone=1'.\n",
        );
        assert_eq!(
            line(forbidden),
            "the lab sandbox cannot start: this host forbids unprivileged user namespaces: bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces. On e.g. debian this can be enabled with 'sysctl kernel.unprivileged_userns_clone=1'."
        );
        assert!(matches!(
            read(exited(1, "bwrap: setting up uid map: Permission denied\n")),
            Err(Unavailable::UserNamespacesForbidden { .. })
        ));
    }

    #[test]
    fn a_launcher_that_does_not_run_and_any_other_refusal_are_each_one_line() {
        assert_eq!(
            line(Err(io::Error::from(io::ErrorKind::NotFound))),
            "the lab sandbox cannot start: bubblewrap is missing: /nix/store/bubblewrap/bin/bwrap: entity not found"
        );
        assert!(matches!(
            read(Err(io::Error::from(io::ErrorKind::PermissionDenied))),
            Err(Unavailable::LauncherMissing { .. })
        ));
        assert_eq!(
            line(Err(io::Error::from_raw_os_error(libc::ENOEXEC))),
            "the lab sandbox cannot start: bubblewrap did not run: /nix/store/bubblewrap/bin/bwrap: Exec format error (os error 8)"
        );
        assert_eq!(
            line(exited(
                1,
                "\nbwrap: Can't read seccomp data: Bad file descriptor\nmore\n"
            )),
            "the lab sandbox cannot start: bwrap: Can't read seccomp data: Bad file descriptor"
        );
        assert_eq!(
            line(exited(127, "")),
            "the lab sandbox cannot start: exit status: 127"
        );
        assert_eq!(
            line(exited(1, "")),
            "the lab sandbox cannot start: exit status: 1"
        );
    }
}
