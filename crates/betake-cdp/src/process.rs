use std::fs::DirBuilder;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process};
use tokio::net::unix::pipe;

use crate::connection::Peer;
use crate::error::{Error, ExecutableProblem};

pub const EXECUTABLE_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING";

pub const LAUNCH_FLAGS: &[&str] = &[
    "--headless",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-sync",
    "--disable-component-update",
    "--disable-background-networking",
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-default-apps",
    "--disable-breakpad",
    "--disable-crashpad-for-testing",
    "--no-service-autorun",
    "--use-mock-keychain",
    "--password-store=basic",
    "--mute-audio",
    "--proxy-server=127.0.0.1:0",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]",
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
        std::env::var_os(EXECUTABLE_VARIABLE)
            .map(|path| Self::new(PathBuf::from(path)))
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
}

impl Drop for ProfileDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn owner_of(profile: &std::ffi::OsStr) -> Option<Pid> {
    let (owner, number) = profile
        .to_str()?
        .strip_prefix(PROFILE_PREFIX)?
        .split_once('-')?;
    number.parse::<u64>().ok()?;
    Pid::from_raw(owner.parse().ok()?)
}

fn remove_orphaned_profiles(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if owner_of(&entry.file_name())
            .is_some_and(|owner| test_kill_process(owner) == Err(Errno::SRCH))
        {
            drop(std::fs::remove_dir_all(entry.path()));
        }
    }
}

type Exit = Result<ExitStatus, io::ErrorKind>;

#[derive(Debug)]
pub(crate) struct Instance {
    child: Child,
    exit: Option<Exit>,
    profile: Option<ProfileDir>,
}

impl Instance {
    fn reap(&mut self) -> Exit {
        *self
            .exit
            .get_or_insert_with(|| self.child.wait().map_err(|error| error.kind()))
    }
}

impl Peer for Instance {
    fn exited(&mut self) -> Option<Exit> {
        if self.exit.is_none() {
            self.exit = self
                .child
                .try_wait()
                .map_err(|error| error.kind())
                .transpose();
        }
        self.exit
    }

    fn release(&mut self) -> Exit {
        let profile = self.profile.take();
        if profile.is_some() {
            let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        }
        let exit = self.reap();
        drop(profile);
        exit
    }
}

#[derive(Debug)]
pub(crate) struct Owner(Arc<Mutex<Instance>>);

impl Owner {
    pub(crate) fn shared(&self) -> Arc<Mutex<Instance>> {
        Arc::clone(&self.0)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release();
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
    remove_orphaned_profiles(&parent);
    let profile = ProfileDir::create(&parent).map_err(failed)?;
    let path = profile.0.clone();
    let mut user_data_dir = std::ffi::OsString::from("--user-data-dir=");
    user_data_dir.push(&path);
    let mut child = Command::new("/bin/sh")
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
        .spawn()
        .map_err(failed)?;
    let commands = child.stdin.take().map(OwnedFd::from);
    let replies = child.stdout.take().map(OwnedFd::from);
    let group = child.id();
    let owner = Owner(Arc::new(Mutex::new(Instance {
        child,
        exit: None,
        profile: Some(profile),
    })));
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
