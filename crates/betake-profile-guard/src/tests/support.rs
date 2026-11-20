use std::fs::{self, DirBuilder, Permissions};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::probe::{ProcessProbe, SystemProbe};
use crate::python::resolve;

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);
const READY: &str = "ready\n";

pub(crate) struct Workspace {
    pub(crate) root: PathBuf,
    pub(crate) profile_dir: PathBuf,
    pub(crate) authority_path: PathBuf,
}

impl Workspace {
    pub(crate) fn new() -> Self {
        let root = loop {
            let name = format!(
                "betake-profile-guard-{}-{}",
                std::process::id(),
                NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
            );
            let candidate = std::env::temp_dir().join(name);
            if private_directory(&candidate).is_ok() {
                break resolve(&candidate).unwrap();
            }
        };
        let profile_dir = root.join("profile");
        private_directory(&profile_dir).unwrap();
        let runtime_dir = root.join("runtime");
        private_directory(&runtime_dir).unwrap();
        Self {
            authority_path: runtime_dir.join("profile-authority.json"),
            profile_dir,
            root,
        }
    }

    pub(crate) fn install(&self, name: &str, payload: &[u8], mode: u32) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, payload).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        path
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn private_directory(path: &Path) -> std::io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

pub(crate) fn probe() -> SystemProbe {
    SystemProbe::from_process_environment()
}

pub(crate) fn own_pid() -> i32 {
    i32::try_from(std::process::id()).unwrap()
}

pub(crate) fn own_start() -> String {
    probe().start(own_pid()).unwrap()
}

pub(crate) fn dead_pid() -> u32 {
    let mut child = Command::new("sh").args(["-c", ":"]).spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

pub(crate) fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub(crate) struct Holder {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Holder {
    pub(crate) fn python(script: &str, arguments: &[&Path]) -> Self {
        let mut command = Command::new("python3");
        command
            .args(["-c", script])
            .args(arguments)
            .env("PYTHONPATH", repository_root().join("src"));
        Self::start(command)
    }

    pub(crate) fn start(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self { child, output }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn line(&mut self) -> String {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        line
    }

    pub(crate) fn ready(mut self) -> Self {
        assert_eq!(READY, self.line());
        self
    }

    pub(crate) fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
