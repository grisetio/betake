use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Access, access};
use rustix::io::{Errno, read};

use crate::clock;
use crate::host::{Connector, Host, LinkFailure, RunFailure};
use crate::locale::{TextEncoding, locale_encoding};
use crate::measure::Platform;

const SEARCH_PATH: &str = "PATH";
const UNSET_SEARCH_PATH: &str = if cfg!(target_os = "macos") {
    "/usr/bin:/bin:/usr/sbin:/sbin"
} else {
    "/bin:/usr/bin"
};
const ONLINE_PROCESSORS: &str = "/sys/devices/system/cpu/online";
const PROCESSOR_STATISTICS: &str = "/proc/stat";
const PROCESSOR_LINE: &str = "cpu";
const CONNECTOR_STATUS: &str = "status";
const LOCALE_TEXT: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];
const MAC_LOCALES: &str = "/usr/share/locale";
const LOCALE_TEXT_TABLE: &str = "LC_CTYPE";
const READ_CHUNK: usize = 8192;
const FIRST_EXIT_PAUSE: Duration = Duration::from_micros(500);
const LONGEST_EXIT_PAUSE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHost;

fn mac_locale_installed(locale: &str) -> bool {
    !locale.contains('/')
        && Path::new(MAC_LOCALES)
            .join(locale)
            .join(LOCALE_TEXT_TABLE)
            .is_file()
}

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

struct Pipe {
    descriptor: OwnedFd,
    kept: bool,
}

fn remaining(deadline: Instant) -> Result<Duration, RunFailure> {
    deadline
        .checked_duration_since(clock::now())
        .filter(|left| !left.is_zero())
        .ok_or(RunFailure::TimedOut)
}

fn drained(mut pipes: Vec<Pipe>, deadline: Instant) -> Result<Vec<u8>, RunFailure> {
    let mut printed = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK];
    while !pipes.is_empty() {
        let wait = Timespec::try_from(remaining(deadline)?).map_err(|_| RunFailure::TimedOut)?;
        let mut watched: Vec<PollFd<'_>> = pipes
            .iter()
            .map(|pipe| PollFd::new(&pipe.descriptor, PollFlags::IN))
            .collect();
        match poll(&mut watched, Some(&wait)) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return Err(RunFailure::Unstartable),
        }
        let ready: Vec<bool> = watched
            .iter()
            .map(|watch| !watch.revents().is_empty())
            .collect();
        let mut open = Vec::with_capacity(pipes.len());
        for (pipe, ready) in pipes.into_iter().zip(ready) {
            if !ready {
                open.push(pipe);
                continue;
            }
            match read(&pipe.descriptor, &mut chunk) {
                Ok(0) => {}
                Ok(count) => {
                    if pipe.kept {
                        printed.extend_from_slice(chunk.get(..count).unwrap_or_default());
                    }
                    open.push(pipe);
                }
                Err(Errno::INTR | Errno::AGAIN) => open.push(pipe),
                Err(_) => return Err(RunFailure::Unstartable),
            }
        }
        pipes = open;
    }
    Ok(printed)
}

fn exited(child: &mut Child, deadline: Instant) -> Result<(), RunFailure> {
    let mut pause = FIRST_EXIT_PAUSE;
    while child
        .try_wait()
        .map_err(|_| RunFailure::Unstartable)?
        .is_none()
    {
        clock::pause(pause.min(remaining(deadline)?));
        pause = pause.saturating_mul(2).min(LONGEST_EXIT_PAUSE);
    }
    Ok(())
}

fn answered(child: &mut Child, deadline: Instant) -> Result<Vec<u8>, RunFailure> {
    let (Some(output), Some(errors)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(RunFailure::Unstartable);
    };
    let printed = drained(
        vec![
            Pipe {
                descriptor: output.into(),
                kept: true,
            },
            Pipe {
                descriptor: errors.into(),
                kept: false,
            },
        ],
        deadline,
    )?;
    exited(child, deadline)?;
    Ok(printed)
}

fn counted_processors(statistics: &str) -> Option<u32> {
    let count = statistics
        .lines()
        .filter(|line| {
            line.strip_prefix(PROCESSOR_LINE)
                .is_some_and(|rest| rest.starts_with(|character: char| character.is_ascii_digit()))
        })
        .count();
    u32::try_from(count).ok().filter(|count| *count > 0)
}

#[cfg(target_os = "linux")]
fn scheduled_processors() -> Option<u32> {
    rustix::thread::sched_getaffinity(None)
        .ok()
        .map(|processors| processors.count())
        .filter(|count| *count > 0)
}

#[cfg(not(target_os = "linux"))]
fn scheduled_processors() -> Option<u32> {
    std::thread::available_parallelism()
        .ok()
        .and_then(|count| u32::try_from(count.get()).ok())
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
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| RunFailure::Unstartable)?;
        let deadline = clock::now() + limit;
        let answer = answered(&mut child, deadline);
        if answer.is_err() {
            let _ = child.kill();
        }
        let _ = child.wait();
        answer
    }

    fn text_encoding(&self) -> TextEncoding {
        let named = LOCALE_TEXT
            .iter()
            .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()));
        match named.map(OsString::into_string) {
            Some(Ok(locale)) => locale_encoding(Platform::current(), &locale, mac_locale_installed),
            Some(Err(_)) | None => TextEncoding::Utf8,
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
                fs::read_to_string(PROCESSOR_STATISTICS)
                    .ok()
                    .and_then(|statistics| counted_processors(&statistics))
            })
            .or_else(scheduled_processors)
            .unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{counted_processors, online_processors};

    #[test]
    fn online_processors_are_counted_across_ranges() {
        assert_eq!(online_processors("0-3\n"), Some(4));
        assert_eq!(online_processors("0,2-3,8-15\n"), Some(11));
        assert_eq!(online_processors("0\n"), Some(1));
        assert_eq!(online_processors(""), None);
        assert_eq!(online_processors("3-0"), None);
    }

    #[test]
    fn processor_statistics_count_each_numbered_processor() {
        let statistics = "cpu  10 0 5 900\ncpu0 5 0 2 450\ncpu1 5 0 3 450\ncpufreq 1\nintr 7\n";
        assert_eq!(counted_processors(statistics), Some(2));
        assert_eq!(counted_processors("intr 7\n"), None);
    }
}
