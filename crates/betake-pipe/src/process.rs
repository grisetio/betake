use std::ffi::OsString;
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

use crate::error::{ExecutableError, ExecutableProblem};
use crate::transport::{Exit, Peer, Teardown};

const LAUNCHER: &str = r#"exec "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable(PathBuf);

impl Executable {
    pub fn new(path: PathBuf) -> Result<Self, ExecutableError> {
        let problem = if !path.is_absolute() {
            Some(ExecutableProblem::NotAbsolute)
        } else if !path.is_file() {
            Some(ExecutableProblem::NotAFile)
        } else {
            None
        };
        match problem {
            Some(problem) => Err(ExecutableError { path, problem }),
            None => Ok(Self(path)),
        }
    }

    pub fn from_environment(
        variable: &str,
        executable_in_directory: &str,
    ) -> Result<Option<Self>, ExecutableError> {
        Self::from_directory(std::env::var_os(variable), executable_in_directory)
    }

    fn from_directory(
        directory: Option<OsString>,
        executable_in_directory: &str,
    ) -> Result<Option<Self>, ExecutableError> {
        directory
            .filter(|value| !value.is_empty())
            .map(|directory| Self::new(PathBuf::from(directory).join(executable_in_directory)))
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
    fn create(parent: &Path, prefix: &str) -> io::Result<Self> {
        loop {
            let number = NEXT_PROFILE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{prefix}{}-{number}", std::process::id()));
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
struct Instance {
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
pub struct Owner(Teardown);

impl Owner {
    pub fn teardown(&self) -> Teardown {
        self.0.clone()
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.finish_here();
    }
}

#[derive(Debug)]
pub struct Launched {
    pub owner: Owner,
    pub group: u32,
    pub profile: PathBuf,
    pub commands: pipe::Sender,
    pub replies: pipe::Receiver,
}

pub fn launch(
    executable: &Executable,
    argv0: &str,
    profile_prefix: &str,
    configure: impl FnOnce(&Path, &mut Command) -> io::Result<()>,
) -> Result<Launched, io::ErrorKind> {
    let parent = std::env::temp_dir();
    let profile = ProfileDir::create(&parent, profile_prefix).map_err(|error| error.kind())?;
    let path = profile.0.clone();
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(LAUNCHER)
        .arg(argv0)
        .arg(executable.path())
        .env_clear()
        .env("HOME", &path)
        .env("TMPDIR", &parent)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    if let Err(error) = configure(&path, &mut command) {
        profile.remove();
        return Err(error.kind());
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            profile.remove();
            return Err(error.kind());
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
        return Err(io::ErrorKind::BrokenPipe);
    };
    Ok(Launched {
        commands: pipe::Sender::from_owned_fd(commands).map_err(|error| error.kind())?,
        replies: pipe::Receiver::from_owned_fd(replies).map_err(|error| error.kind())?,
        owner,
        group,
        profile: path,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{Executable, ProcGroup, proc_group};
    use crate::error::{ExecutableError, ExecutableProblem};

    #[test]
    fn empty_or_unset_environment_directory_yields_none() {
        assert_eq!(Ok(None), Executable::from_directory(None, "bin/browser"));
        assert_eq!(
            Ok(None),
            Executable::from_directory(Some(OsString::new()), "bin/browser")
        );
        assert_eq!(
            Err(ExecutableError {
                path: PathBuf::from("relative/bin/browser"),
                problem: ExecutableProblem::NotAbsolute,
            }),
            Executable::from_directory(Some(OsString::from("relative")), "bin/browser")
        );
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
