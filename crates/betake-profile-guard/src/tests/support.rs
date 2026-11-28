use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, Permissions};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::authority::{Authority, ProfileLease};
use crate::clock::Clock;
use crate::error::ProfileGuardError;
use crate::probe::{ProcessProbe, SystemProbe};
use crate::processes::{BrowserProcesses, CloseOutcome, ShutdownPolicy};
use crate::proof::ExitProof;
use crate::python::resolve;
use crate::table::sealed::Sealed;
use crate::table::{ProcessKey, ProcessRecord, ProcessTable, ProcessTableError, Signal};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);
const READY: &str = "ready\n";

pub(crate) struct Workspace {
    pub(crate) root: PathBuf,
    pub(crate) profile_dir: PathBuf,
    pub(crate) authority_path: PathBuf,
}

impl Workspace {
    pub(crate) fn new() -> Self {
        Self::with_profile("profile")
    }

    pub(crate) fn with_profile(profile: &str) -> Self {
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
        let profile_dir = root.join(profile);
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

fn holder_program() -> PathBuf {
    let path = std::env::current_exe()
        .ok()
        .and_then(|test| Some(test.parent()?.parent()?.join("betake-profile-holder")))
        .unwrap_or_default();
    assert!(
        path.is_file(),
        "betake-profile-holder is not built beside the profile guard's tests; run the crate's or the whole workspace's tests, or cargo build --locked --bins first"
    );
    path
}

pub(crate) struct Holder {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Holder {
    pub(crate) fn leaving_when_asked(arguments: &[&Path]) -> Self {
        let mut command = Command::new(holder_program());
        command.args(arguments);
        Self::start(command)
    }

    pub(crate) fn ignoring_terminate(arguments: &[&Path]) -> Self {
        let mut command = Command::new("sh");
        command
            .args(["-c", "trap '' TERM; exec \"$0\" \"$@\""])
            .arg(holder_program())
            .args(arguments);
        Self::start(command)
    }

    pub(crate) fn locking(path: &Path) -> Self {
        Self::leaving_when_asked(&[Path::new("--lock"), path])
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

    pub(crate) fn close_input(&mut self) {
        drop(self.child.stdin.take());
    }

    pub(crate) fn exit(&mut self) -> ExitStatus {
        self.child.wait().unwrap()
    }

    pub(crate) fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn fast_policy() -> ShutdownPolicy {
    ShutdownPolicy::new(
        Duration::from_millis(150),
        Duration::from_millis(150),
        Duration::from_millis(150),
        Duration::from_millis(10),
    )
    .unwrap()
}

#[derive(Default)]
pub(crate) struct FakeClock {
    now: Cell<Duration>,
}

impl FakeClock {
    pub(crate) fn advance(&self, duration: Duration) {
        self.now.set(self.now.get() + duration);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.now.get()
    }

    fn sleep(&self, duration: Duration) {
        self.advance(duration);
    }
}

#[derive(Default)]
pub(crate) struct FakeTable {
    pub(crate) records: RefCell<BTreeMap<i64, ProcessRecord>>,
    pub(crate) sent: RefCell<Vec<(i64, Signal)>>,
    pub(crate) immune: RefCell<BTreeSet<(i64, Signal)>>,
    pub(crate) exits_after_snapshots: RefCell<BTreeMap<i64, u64>>,
    pub(crate) put_after_snapshot: RefCell<BTreeMap<u64, Vec<ProcessRecord>>>,
    pub(crate) snapshots: Cell<u64>,
    pub(crate) failing: Cell<bool>,
}

impl FakeTable {
    pub(crate) fn put(&self, records: impl IntoIterator<Item = ProcessRecord>) {
        let mut known = self.records.borrow_mut();
        for record in records {
            known.insert(record.pid, record);
        }
    }

    pub(crate) fn remove(&self, pids: impl IntoIterator<Item = i64>) {
        let mut known = self.records.borrow_mut();
        for pid in pids {
            known.remove(&pid);
        }
    }
}

impl Sealed for FakeTable {}

impl ProcessTable for FakeTable {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
        if self.failing.get() {
            return Err(ProcessTableError);
        }
        let taken = self.snapshots.get() + 1;
        self.snapshots.set(taken);
        let due: Vec<i64> = self
            .exits_after_snapshots
            .borrow()
            .iter()
            .filter(|(_, limit)| taken >= **limit)
            .map(|(pid, _)| *pid)
            .collect();
        for pid in &due {
            self.exits_after_snapshots.borrow_mut().remove(pid);
        }
        self.remove(due);
        let records = self.records.borrow().values().cloned().collect();
        let late = self.put_after_snapshot.borrow_mut().remove(&taken);
        self.put(late.into_iter().flatten());
        Ok(records)
    }

    fn send(&self, process: &ProcessKey, signal: Signal) {
        self.sent.borrow_mut().push((process.pid(), signal));
        if !self.immune.borrow().contains(&(process.pid(), signal)) {
            self.remove([process.pid()]);
        }
    }
}

pub(crate) fn acquire(
    space: &Workspace,
    probe: &impl ProcessProbe,
) -> Result<ProfileLease, ProfileGuardError> {
    let authority = Authority::claim(&space.profile_dir, &space.authority_path, probe)?;
    let leftovers = processes_of(&space.profile_dir).reap_leftovers(
        &authority,
        &space.root.join("firefox"),
        &FakeTable::default(),
        &FakeClock::default(),
    )?;
    authority.verify(leftovers, probe)
}

pub(crate) fn processes_of(profile_dir: &Path) -> BrowserProcesses {
    BrowserProcesses::new(profile_dir, std::process::id(), fast_policy())
}

pub(crate) fn exit_proof(profile_dir: &Path, lease: &ProfileLease) -> ExitProof {
    match processes_of(profile_dir)
        .close(lease, &FakeTable::default(), &FakeClock::default())
        .unwrap()
    {
        CloseOutcome::Exited { proof, .. } => proof,
        CloseOutcome::Stuck => panic!("an empty process table left the close stuck"),
    }
}
