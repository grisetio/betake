use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rustix::fs::{Access, access};

use crate::host::{Connector, Host, LinkFailure, RunFailure};

const SEARCH_PATH: &str = "PATH";
const UNSET_SEARCH_PATH: &str = if cfg!(target_os = "macos") {
    "/usr/bin:/bin:/usr/sbin:/sbin"
} else {
    "/bin:/usr/bin"
};
const ONLINE_PROCESSORS: &str = "/sys/devices/system/cpu/online";
const CONNECTOR_STATUS: &str = "status";

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHost;

fn is_program(candidate: &Path) -> bool {
    !candidate.is_dir() && access(candidate, Access::EXISTS | Access::EXEC_OK).is_ok()
}

fn online_processors(listed: &str) -> Option<u32> {
    listed
        .trim()
        .split(',')
        .map(|range| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let (first, last) = (first.parse::<u32>().ok()?, last.parse::<u32>().ok()?);
            last.checked_sub(first)?.checked_add(1)
        })
        .sum()
}

impl Host for SystemHost {
    fn find(&self, program: &str) -> Option<PathBuf> {
        let search =
            std::env::var_os(SEARCH_PATH).unwrap_or_else(|| OsString::from(UNSET_SEARCH_PATH));
        if search.is_empty() {
            return None;
        }
        std::env::split_paths(&search)
            .map(|directory| directory.join(program))
            .find(|candidate| is_program(candidate))
    }

    fn run(
        &self,
        executable: &Path,
        arguments: &[&str],
        limit: Duration,
    ) -> Result<Vec<u8>, RunFailure> {
        let mut child = Command::new(executable)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| RunFailure::Unstartable)?;
        let (printed, answer) = mpsc::channel();
        if let Some(mut output) = child.stdout.take() {
            thread::spawn(move || {
                let mut bytes = Vec::new();
                let read = output.read_to_end(&mut bytes).map(|_| bytes);
                let _ = printed.send(read);
            });
        }
        let answered = answer.recv_timeout(limit);
        let _ = child.kill();
        let _ = child.wait();
        match answered {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(_)) => Err(RunFailure::Unstartable),
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                Err(RunFailure::TimedOut)
            }
        }
    }

    fn variable(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn local_time_link(&self, local_time: &Path) -> Result<String, LinkFailure> {
        match fs::read_link(local_time) {
            Ok(target) => Ok(target.to_string_lossy().into_owned()),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(LinkFailure::Missing),
            Err(_) => Err(LinkFailure::Unreadable),
        }
    }

    fn connectors(&self, directory: &Path) -> Vec<Connector> {
        let Ok(entries) = fs::read_dir(directory) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .map(|entry| Connector {
                name: entry.file_name().to_string_lossy().into_owned(),
                status: fs::read_to_string(entry.path().join(CONNECTOR_STATUS)).ok(),
            })
            .collect()
    }

    fn logical_cores(&self) -> u32 {
        fs::read_to_string(ONLINE_PROCESSORS)
            .ok()
            .and_then(|listed| online_processors(&listed))
            .or_else(|| {
                thread::available_parallelism()
                    .ok()
                    .and_then(|count| u32::try_from(count.get()).ok())
            })
            .unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::online_processors;

    #[test]
    fn online_processors_are_counted_across_ranges() {
        assert_eq!(online_processors("0-3\n"), Some(4));
        assert_eq!(online_processors("0,2-3,8-15\n"), Some(11));
        assert_eq!(online_processors("0\n"), Some(1));
        assert_eq!(online_processors(""), None);
        assert_eq!(online_processors("3-0"), None);
    }
}
