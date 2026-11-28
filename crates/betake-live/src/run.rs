use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::clock;

const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{program} did not start: {source}")]
    Spawn { program: String, source: io::Error },
    #[error("{program} gave no answer in {seconds} s")]
    Timeout { program: String, seconds: u64 },
    #[error("{program} could not be awaited: {source}")]
    Wait { program: String, source: io::Error },
}

impl RunError {
    pub fn not_found(&self) -> bool {
        match self {
            Self::Spawn { source, .. } => source.kind() == io::ErrorKind::NotFound,
            Self::Timeout { .. } | Self::Wait { .. } => false,
        }
    }
}

fn drain(source: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut source) = source {
            let _ = source.read_to_end(&mut out);
        }
        out
    })
}

pub fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if clock::now() >= deadline {
            return Ok(None);
        }
        clock::pause(POLL);
    }
}

pub fn exit_code(status: ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt as _;
    status
        .code()
        .or_else(|| status.signal().map(|signal| -signal))
}

pub fn run_captured(mut command: Command, timeout: Duration) -> Result<Completed, RunError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| RunError::Spawn {
            program: program.clone(),
            source,
        })?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let waited =
        wait_until(&mut child, clock::now() + timeout).map_err(|source| RunError::Wait {
            program: program.clone(),
            source,
        })?;
    let Some(status) = waited else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunError::Timeout {
            program,
            seconds: timeout.as_secs(),
        });
    };
    let text = |handle: JoinHandle<Vec<u8>>| {
        String::from_utf8_lossy(&handle.join().unwrap_or_default()).into_owned()
    };
    Ok(Completed {
        status: exit_code(status),
        stdout: text(stdout),
        stderr: text(stderr),
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use super::{Completed, RunError, run_captured};

    #[test]
    fn a_run_returns_its_status_and_both_streams() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo out; echo err >&2; exit 3"]);
        assert_eq!(
            Completed {
                status: Some(3),
                stdout: "out\n".into(),
                stderr: "err\n".into(),
            },
            run_captured(command, Duration::from_secs(10)).unwrap()
        );
    }

    #[test]
    fn a_run_past_its_timeout_is_killed() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        assert!(matches!(
            run_captured(command, Duration::from_millis(200)),
            Err(RunError::Timeout { .. })
        ));
    }

    #[test]
    fn a_missing_program_is_named_as_missing() {
        let error = run_captured(
            Command::new("/nonexistent/betake-live-program"),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(error.not_found(), "{error}");
    }
}
