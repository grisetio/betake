use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};

use crate::clock::{Clock, SystemClock};
use crate::python;

const EVERY_CATEGORY: &str = "LC_ALL";
const CHARACTER_CATEGORY: &str = "LC_CTYPE";
const TIME_CATEGORY: &str = "LC_TIME";
const FIXED_LOCALE: &str = "C";
const START_TIME_LIMIT: Duration = Duration::from_secs(2);
const LINUX_START_TIME_FIELD: usize = 21;
const EXIT_POLL: Duration = Duration::from_millis(5);
const PACKAGED_PS: Option<&str> = option_env!("BETAKE_PS_BIN");
const SYSTEM_PS: [&str; 3] = ["/bin/ps", "/usr/bin/ps", "/run/current-system/sw/bin/ps"];

pub trait ProcessProbe {
    fn exists(&self, pid: i32) -> bool;
    fn start(&self, pid: i32) -> Option<String>;
}

#[derive(Debug, Clone)]
pub struct SystemProbe {
    ps: Option<PathBuf>,
    environment: Vec<(OsString, OsString)>,
}

impl SystemProbe {
    pub fn new(environment: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        Self {
            ps: trusted_ps(),
            environment: start_time_stable_environment(environment),
        }
    }

    #[must_use]
    pub fn from_process_environment() -> Self {
        Self::new(std::env::vars_os())
    }

    fn darwin_start(&self, pid: i32) -> Option<String> {
        let listing = run_ps(
            self.ps.as_deref()?,
            &["-p", &pid.to_string(), "-o", "lstart="],
            &self.environment,
            START_TIME_LIMIT,
        )?;
        let value = python::strip(&listing);
        (!value.is_empty()).then(|| format!("darwin:{value}"))
    }
}

fn linux_start(pid: i32) -> Option<String> {
    let status = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let status = String::from_utf8(status).ok()?;
    status
        .split(python::is_space)
        .filter(|field| !field.is_empty())
        .nth(LINUX_START_TIME_FIELD)
        .map(|ticks| format!("linux:{ticks}"))
}

impl ProcessProbe for SystemProbe {
    fn exists(&self, pid: i32) -> bool {
        if pid <= 0 {
            return true;
        }
        let Some(pid) = Pid::from_raw(pid) else {
            return true;
        };
        !matches!(test_kill_process(pid), Err(Errno::SRCH))
    }

    fn start(&self, pid: i32) -> Option<String> {
        if cfg!(target_os = "linux") {
            linux_start(pid)
        } else if cfg!(target_os = "macos") {
            self.darwin_start(pid)
        } else {
            None
        }
    }
}

pub(crate) fn trusted_ps() -> Option<PathBuf> {
    PACKAGED_PS
        .into_iter()
        .chain(SYSTEM_PS)
        .map(Path::new)
        .find(|path| path.is_absolute() && path.is_file())
        .map(Path::to_path_buf)
}

pub(crate) fn start_time_stable_environment(
    environment: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    let mut stable: Vec<(OsString, OsString)> = Vec::new();
    let mut every_category = OsString::new();
    for (name, value) in environment {
        if name == EVERY_CATEGORY {
            every_category = value;
        } else {
            set(&mut stable, name, value);
        }
    }
    if !every_category.is_empty() {
        set(
            &mut stable,
            OsString::from(CHARACTER_CATEGORY),
            every_category,
        );
    }
    set(
        &mut stable,
        OsString::from(TIME_CATEGORY),
        OsString::from(FIXED_LOCALE),
    );
    stable
}

fn set(environment: &mut Vec<(OsString, OsString)>, name: OsString, value: OsString) {
    match environment.iter_mut().find(|(known, _)| *known == name) {
        Some(entry) => entry.1 = value,
        None => environment.push((name, value)),
    }
}

pub(crate) fn run_ps(
    ps: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
    limit: Duration,
) -> Option<String> {
    let mut child = Command::new(ps)
        .args(arguments)
        .env_clear()
        .envs(
            environment
                .iter()
                .map(|(name, value)| (OsStr::new(name), OsStr::new(value))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let clock = SystemClock::new();
    let Some(mut output) = child.stdout.take() else {
        reap(&mut child);
        return None;
    };
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut listing = Vec::new();
        let read = output.read_to_end(&mut listing).map(|_| listing);
        let _ = sender.send(read);
    });
    let finished = receiver
        .recv_timeout(limit)
        .ok()
        .and_then(Result::ok)
        .and_then(|listing| Some((listing, exit_within(&mut child, limit, &clock)?)));
    let Some((listing, status)) = finished else {
        reap(&mut child);
        return None;
    };
    if status.success() {
        String::from_utf8(listing).ok()
    } else {
        None
    }
}

fn exit_within(child: &mut Child, limit: Duration, clock: &impl Clock) -> Option<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        let remaining = limit.saturating_sub(clock.now());
        if remaining.is_zero() {
            return None;
        }
        clock.sleep(EXIT_POLL.min(remaining));
    }
}

fn reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
