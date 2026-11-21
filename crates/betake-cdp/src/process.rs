use std::fs::DirBuilder;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::net::unix::pipe;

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

const LAUNCHER: &str = r#"profile=$1; shift; "$@" 3<&0 4>&1 0</dev/null 1>/dev/null; status=$?; /bin/rm -rf -- "$profile"; exit "$status""#;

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
pub(crate) struct ProfileDir(PathBuf);

impl ProfileDir {
    fn create() -> io::Result<Self> {
        let parent = std::env::temp_dir();
        loop {
            let number = NEXT_PROFILE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("betake-cdp-{}-{number}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ProfileDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[derive(Debug)]
pub(crate) struct Process {
    child: Child,
    exit: Option<Result<ExitStatus, io::ErrorKind>>,
}

impl Process {
    pub(crate) fn group(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn terminate(&mut self) -> Result<ExitStatus, io::ErrorKind> {
        if let Some(exit) = self.exit {
            return exit;
        }
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        let exit = self.child.wait().map_err(|error| error.kind());
        self.exit = Some(exit);
        exit
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[derive(Debug)]
pub(crate) struct Launched {
    pub(crate) process: Process,
    pub(crate) commands: pipe::Sender,
    pub(crate) replies: pipe::Receiver,
    pub(crate) profile: ProfileDir,
}

pub(crate) fn launch(executable: &Executable) -> Result<Launched, Error> {
    let failed = |error: io::Error| Error::Launch(error.kind());
    let profile = ProfileDir::create().map_err(failed)?;
    let mut user_data_dir = std::ffi::OsString::from("--user-data-dir=");
    user_data_dir.push(profile.path());
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(LAUNCHER)
        .arg("betake-cdp")
        .arg(profile.path())
        .arg(executable.path())
        .args(LAUNCH_FLAGS)
        .arg(user_data_dir)
        .env_clear()
        .env("HOME", profile.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(failed)?;
    let commands = child.stdin.take().map(OwnedFd::from);
    let replies = child.stdout.take().map(OwnedFd::from);
    let process = Process { child, exit: None };
    let (Some(commands), Some(replies)) = (commands, replies) else {
        return Err(Error::Launch(io::ErrorKind::BrokenPipe));
    };
    Ok(Launched {
        commands: pipe::Sender::from_owned_fd(commands).map_err(failed)?,
        replies: pipe::Receiver::from_owned_fd(replies).map_err(failed)?,
        process,
        profile,
    })
}
