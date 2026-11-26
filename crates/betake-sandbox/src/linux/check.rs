use std::ffi::OsString;
use std::io;
use std::process::Output;

use super::{SandboxPath, behind_the_walls};
use crate::SandboxedCommand;

const SHELL_COULD_NOT_RUN_IT: [i32; 2] = [126, 127];
const NAMESPACE_WORDS: [&str; 2] = ["namespace", "uid map"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error("the lab sandbox cannot start: the shell did not run: {reason}")]
    ShellDidNotRun { reason: String },
    #[error("the lab sandbox cannot start: bubblewrap is missing: {reason}")]
    LauncherMissing { reason: String },
    #[error(
        "the lab sandbox cannot start: this host forbids unprivileged user namespaces: {reason}"
    )]
    UserNamespacesForbidden { reason: String },
    #[error("the lab sandbox cannot start: {reason}")]
    Refused { reason: String },
}

pub fn start_check(launcher: &SandboxPath, filter: &SandboxPath) -> SandboxedCommand<'static> {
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

pub fn read_start_check(outcome: io::Result<Output>) -> Result<(), Unavailable> {
    let output = match outcome {
        Ok(output) if output.status.success() => return Ok(()),
        Ok(output) => output,
        Err(error) => {
            return Err(Unavailable::ShellDidNotRun {
                reason: one_line(&error.to_string()).unwrap_or_else(|| error.kind().to_string()),
            });
        }
    };
    let reason = one_line(&String::from_utf8_lossy(&output.stderr))
        .unwrap_or_else(|| output.status.to_string());
    let shell_could_not_run_it = output
        .status
        .code()
        .is_some_and(|code| SHELL_COULD_NOT_RUN_IT.contains(&code));
    let about_namespaces = NAMESPACE_WORDS
        .iter()
        .any(|word| reason.to_ascii_lowercase().contains(word));
    Err(if shell_could_not_run_it {
        Unavailable::LauncherMissing { reason }
    } else if about_namespaces {
        Unavailable::UserNamespacesForbidden { reason }
    } else {
        Unavailable::Refused { reason }
    })
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use super::{Unavailable, read_start_check, start_check};
    use crate::linux::SandboxPath;

    fn exited(code: i32, stderr: &str) -> io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    fn line(outcome: io::Result<Output>) -> String {
        read_start_check(outcome).unwrap_err().to_string()
    }

    #[test]
    fn the_check_builds_every_wall_around_a_program_that_does_nothing() {
        let check = start_check(
            &SandboxPath::new("/nix/store/bubblewrap/bin/bwrap").unwrap(),
            &SandboxPath::new("/run/user/1000/betake/lab/filter").unwrap(),
        );
        assert_eq!(check.program().to_str(), Some("/bin/sh"));
        assert_eq!(
            check.arguments(),
            [
                "-c",
                r#"exec 9<"$1" && shift && exec "$@""#,
                "betake-lab-sandbox",
                "/run/user/1000/betake/lab/filter",
                "/nix/store/bubblewrap/bin/bwrap",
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
                "/nix/store/bubblewrap/bin/bwrap",
                "--version",
            ]
        );
        assert_eq!(read_start_check(exited(0, "")), Ok(()));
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
            read_start_check(exited(1, "bwrap: setting up uid map: Permission denied\n")),
            Err(Unavailable::UserNamespacesForbidden { .. })
        ));
    }

    #[test]
    fn a_missing_launcher_and_any_other_refusal_are_each_one_line() {
        assert_eq!(
            line(exited(
                127,
                "sh: 1: exec: /nix/store/bubblewrap/bin/bwrap: not found\n"
            )),
            "the lab sandbox cannot start: bubblewrap is missing: sh: 1: exec: /nix/store/bubblewrap/bin/bwrap: not found"
        );
        assert_eq!(
            line(exited(
                1,
                "\nbwrap: Can't read seccomp data: Bad file descriptor\nmore\n"
            )),
            "the lab sandbox cannot start: bwrap: Can't read seccomp data: Bad file descriptor"
        );
        assert_eq!(
            line(exited(1, "")),
            "the lab sandbox cannot start: exit status: 1"
        );
        assert_eq!(
            line(Err(io::Error::from(io::ErrorKind::NotFound))),
            "the lab sandbox cannot start: the shell did not run: entity not found"
        );
    }
}
