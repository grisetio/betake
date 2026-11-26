use std::fs::DirBuilder;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process_group, test_kill_process_group, waitid,
};
use tokio::net::unix::pipe;

use crate::connection::{Exit, Peer, Teardown};
use crate::error::{Error, ExecutableProblem};

pub const DIRECTORY_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING_DIR";

#[cfg(target_os = "macos")]
pub const EXECUTABLE_IN_DIRECTORY: &str =
    "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";

#[cfg(not(target_os = "macos"))]
pub const EXECUTABLE_IN_DIRECTORY: &str = "chrome";

pub const LAUNCH_FLAGS: &[&str] = &[
    "--headless",
    "--remote-debugging-pipe",
    #[cfg(target_os = "macos")]
    "--disable-frame-rate-limit",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-sync",
    "--disable-component-update",
    "--disable-background-networking",
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-default-apps",
    "--disable-popup-blocking",
    "--disable-breakpad",
    "--disable-crashpad-for-testing",
    "--no-service-autorun",
    "--use-mock-keychain",
    "--password-store=basic",
    "--mute-audio",
    "--proxy-server=127.0.0.1:0",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE ::1",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-features=MediaRouter,DialMediaRouteProvider",
];

const LAUNCHER: &str = r#"exec "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#;

const PROFILE_PREFIX: &str = "betake-cdp-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable(PathBuf);

impl Executable {
    pub fn new(path: PathBuf) -> Result<Self, Error> {
        let problem = if !path.is_absolute() {
            Some(ExecutableProblem::NotAbsolute)
        } else if !path.is_file() {
            Some(ExecutableProblem::NotAFile)
        } else {
            None
        };
        match problem {
            Some(problem) => Err(Error::Executable { path, problem }),
            None => Ok(Self(path)),
        }
    }

    pub fn from_environment() -> Result<Option<Self>, Error> {
        std::env::var_os(DIRECTORY_VARIABLE)
            .map(|directory| Self::new(PathBuf::from(directory).join(EXECUTABLE_IN_DIRECTORY)))
            .transpose()
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

static NEXT_PROFILE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct ProfileDir(PathBuf);

impl ProfileDir {
    fn create(parent: &Path) -> io::Result<Self> {
        loop {
            let number = NEXT_PROFILE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{PROFILE_PREFIX}{}-{number}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn remove(self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[derive(Debug)]
pub(crate) struct Instance {
    child: Child,
    leader: Pid,
    exit: Option<Exit>,
    profile: Option<ProfileDir>,
}

impl Peer for Instance {
    fn exited(&mut self) -> Option<Exit> {
        if self.exit.is_none() {
            let exited = waitid(
                WaitId::Pid(self.leader),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            );
            match exited {
                Ok(Some(_)) => {}
                Ok(None) => return None,
                Err(errno) => return Some(Err(io::Error::from(errno).kind())),
            }
        }
        Some(self.stop())
    }

    fn stop(&mut self) -> Exit {
        *self.exit.get_or_insert_with(|| {
            let _ = kill_process_group(self.leader, Signal::KILL);
            self.child.wait().map_err(|error| error.kind())
        })
    }

    fn lingering(&self) -> bool {
        self.profile.is_some() && group_alive(self.leader)
    }

    fn clean(&mut self) {
        if let Some(profile) = self.profile.take() {
            profile.remove();
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn group_alive(leader: Pid) -> bool {
    test_kill_process_group(leader).is_ok()
}

#[cfg(target_os = "linux")]
fn group_alive(leader: Pid) -> bool {
    if test_kill_process_group(leader).is_err() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    let group = leader.as_raw_nonzero().get();
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
            continue;
        }
        match std::fs::read(entry.path().join("stat")) {
            Ok(stat) => match proc_group(&stat) {
                ProcGroup::Live(member) if member == group => return true,
                ProcGroup::Live(_) | ProcGroup::Dead => {}
                ProcGroup::Unknown => return true,
            },
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || rustix::io::Errno::from_io_error(&error)
                        == Some(rustix::io::Errno::SRCH) => {}
            Err(_) => return true,
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Eq, PartialEq)]
enum ProcGroup {
    Live(i32),
    Dead,
    Unknown,
}

#[cfg(any(target_os = "linux", test))]
fn proc_group(stat: &[u8]) -> ProcGroup {
    let Some(close) = stat.iter().rposition(|&byte| byte == b')') else {
        return ProcGroup::Unknown;
    };
    let Some(after_name) = stat
        .get(close + 1..)
        .and_then(|tail| std::str::from_utf8(tail).ok())
    else {
        return ProcGroup::Unknown;
    };
    let mut fields = after_name.split_ascii_whitespace();
    let Some(state) = fields.next() else {
        return ProcGroup::Unknown;
    };
    let Some(group) = fields.nth(1).and_then(|field| field.parse::<i32>().ok()) else {
        return ProcGroup::Unknown;
    };
    if matches!(state, "Z" | "X" | "x") {
        ProcGroup::Dead
    } else {
        ProcGroup::Live(group)
    }
}

#[derive(Debug)]
pub(crate) struct Owner(Teardown);

impl Owner {
    pub(crate) fn teardown(&self) -> Teardown {
        self.0.clone()
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.finish_here();
    }
}

#[derive(Debug)]
pub(crate) struct Launched {
    pub(crate) owner: Owner,
    pub(crate) group: u32,
    pub(crate) profile: PathBuf,
    pub(crate) commands: pipe::Sender,
    pub(crate) replies: pipe::Receiver,
}

pub(crate) fn launch(executable: &Executable) -> Result<Launched, Error> {
    let failed = |error: io::Error| Error::Launch(error.kind());
    let parent = std::env::temp_dir();
    let profile = ProfileDir::create(&parent).map_err(failed)?;
    let path = profile.0.clone();
    let mut user_data_dir = std::ffi::OsString::from("--user-data-dir=");
    user_data_dir.push(&path);
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg(LAUNCHER)
        .arg("betake-cdp")
        .arg(executable.path())
        .args(LAUNCH_FLAGS)
        .arg(user_data_dir)
        .env_clear()
        .env("HOME", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            profile.remove();
            return Err(failed(error));
        }
    };
    let commands = child.stdin.take().map(OwnedFd::from);
    let replies = child.stdout.take().map(OwnedFd::from);
    let group = child.id();
    let leader = Pid::from_child(&child);
    let instance = Arc::new(Mutex::new(Instance {
        child,
        leader,
        exit: None,
        profile: Some(profile),
    }));
    let owner = Owner(Teardown::new(instance));
    let (Some(commands), Some(replies)) = (commands, replies) else {
        return Err(Error::Launch(io::ErrorKind::BrokenPipe));
    };
    Ok(Launched {
        commands: pipe::Sender::from_owned_fd(commands).map_err(failed)?,
        replies: pipe::Receiver::from_owned_fd(replies).map_err(failed)?,
        owner,
        group,
        profile: path,
    })
}

#[cfg(test)]
mod tests {
    use super::{LAUNCH_FLAGS, ProcGroup, proc_group};

    #[test]
    fn loopback_hosts_are_excluded_from_the_resolver_block_without_brackets() {
        let rules = LAUNCH_FLAGS
            .iter()
            .find_map(|flag| flag.strip_prefix("--host-resolver-rules="))
            .unwrap();
        let excluded: Vec<&str> = rules
            .split(", ")
            .filter_map(|rule| rule.strip_prefix("EXCLUDE "))
            .collect();
        assert_eq!(vec!["localhost", "127.0.0.1", "::1"], excluded);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_flags_include_disable_frame_rate_limit() {
        assert!(LAUNCH_FLAGS.contains(&"--disable-frame-rate-limit"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_launch_flags_omit_disable_frame_rate_limit() {
        assert!(!LAUNCH_FLAGS.contains(&"--disable-frame-rate-limit"));
    }

    #[test]
    fn launch_allows_scripted_popups_for_lab_fixtures() {
        assert!(LAUNCH_FLAGS.contains(&"--disable-popup-blocking"));
    }

    #[test]
    fn a_proc_stat_line_names_the_group_of_a_live_process_and_marks_zombies_dead() {
        assert_eq!(
            ProcGroup::Live(4242),
            proc_group(b"4243 (chrome (gpu) ) S 1 4242 4242 0 -1 4194560 0 0")
        );
        assert_eq!(ProcGroup::Live(7), proc_group(b"8 (a) b) R 7 7 7 0 -1"));
        assert_eq!(
            ProcGroup::Live(4242),
            proc_group(b"4243 (non-\xff\xfe-utf8) S 1 4242 4242 0 -1")
        );
        assert_eq!(
            ProcGroup::Dead,
            proc_group(b"4243 (chrome) Z 1 4242 4242 0 -1")
        );
        assert_eq!(
            ProcGroup::Dead,
            proc_group(b"4243 (chrome) X 1 4242 4242 0 -1")
        );
        assert_eq!(ProcGroup::Unknown, proc_group(b"4243 (chrome"));
    }
}
