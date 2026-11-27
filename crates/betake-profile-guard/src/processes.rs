use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::authority::{Authority, ProfileLease};
use crate::clock::Clock;
use crate::error::ProfileGuardError;
use crate::proof::{ClaimId, ExitProof, LeftoversCleared};
use crate::python::{is_space, path_text, resolve, split_fields};
use crate::table::{ProcessRecord, ProcessTable, ProcessTableError, Signal};

const MAX_LINEAGE_DEPTH: usize = 64;
const PROFILE_FLAG: &str = "-profile";
const INIT_PID: i64 = 1;

static NEXT_TRACKER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackerId(u64);

impl TrackerId {
    fn next() -> Self {
        Self(NEXT_TRACKER.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CloseRefused {
    #[error("the lease is for another profile")]
    ForeignLease,
    #[error("the graceful window was opened by another tracker")]
    ForeignWindow,
    #[error("the browser's processes could not be surveyed before the close")]
    Unsurveyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("poll_interval must be positive")]
pub struct PollIntervalNotPositive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownPolicy {
    graceful_timeout: Duration,
    terminate_timeout: Duration,
    kill_timeout: Duration,
    poll_interval: Duration,
}

impl ShutdownPolicy {
    pub const fn new(
        graceful_timeout: Duration,
        terminate_timeout: Duration,
        kill_timeout: Duration,
        poll_interval: Duration,
    ) -> Result<Self, PollIntervalNotPositive> {
        if poll_interval.is_zero() {
            return Err(PollIntervalNotPositive);
        }
        Ok(Self {
            graceful_timeout,
            terminate_timeout,
            kill_timeout,
            poll_interval,
        })
    }

    #[must_use]
    pub const fn graceful_timeout(&self) -> Duration {
        self.graceful_timeout
    }

    #[must_use]
    pub const fn terminate_timeout(&self) -> Duration {
        self.terminate_timeout
    }

    #[must_use]
    pub const fn kill_timeout(&self) -> Duration {
        self.kill_timeout
    }
}

impl Default for ShutdownPolicy {
    fn default() -> Self {
        Self {
            graceful_timeout: Duration::from_secs(10),
            terminate_timeout: Duration::from_secs(5),
            kill_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(100),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
    pub members: Vec<ProcessRecord>,
    pub strangers: Vec<ProcessRecord>,
}

impl Membership {
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.members.is_empty() && self.strangers.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClosePhase {
    Graceful,
    Terminate,
    Kill,
}

#[derive(Debug)]
#[must_use]
pub enum CloseOutcome {
    Exited { proof: ExitProof, phase: ClosePhase },
    Stuck,
}

#[derive(Debug)]
#[must_use]
pub struct GracefulWindow {
    tracker: TrackerId,
    deadline: Duration,
    claim: ClaimId,
}

type Live<'a> = BTreeMap<i64, &'a ProcessRecord>;
type Started = BTreeMap<i64, String>;

fn live(records: &[ProcessRecord]) -> Live<'_> {
    records
        .iter()
        .filter(|record| !record.defunct)
        .map(|record| (record.pid, record))
        .collect()
}

fn children(live: &Live<'_>) -> BTreeMap<i64, Vec<i64>> {
    let mut children: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for record in live.values() {
        children
            .entry(record.parent_pid)
            .or_default()
            .push(record.pid);
    }
    children
}

fn still_running<'a>(live: &Live<'a>, known: &Started) -> Vec<&'a ProcessRecord> {
    known
        .iter()
        .filter_map(|(pid, started)| live.get(pid).filter(|record| record.started == *started))
        .copied()
        .collect()
}

fn grow_tree<'a>(live: &Live<'a>, known: &mut Started, roots: Vec<i64>) -> Vec<&'a ProcessRecord> {
    let children = children(live);
    let mut pending = roots;
    let mut visited = BTreeSet::new();
    let mut tree = Vec::new();
    while let Some(pid) = pending.pop() {
        let Some(record) = live.get(&pid) else {
            continue;
        };
        if !visited.insert(pid) {
            continue;
        }
        known.insert(pid, record.started.clone());
        tree.push(*record);
        pending.extend(children.get(&pid).into_iter().flatten());
    }
    tree
}

#[derive(Debug)]
pub struct BrowserProcesses {
    id: TrackerId,
    profile: Option<String>,
    profile_paths: BTreeSet<String>,
    profile_arguments: Vec<String>,
    owner_pid: i64,
    policy: ShutdownPolicy,
    members: Started,
}

impl BrowserProcesses {
    #[must_use]
    pub fn new(profile_dir: &Path, owner_pid: u32, policy: ShutdownPolicy) -> Self {
        let given = path_text(profile_dir);
        let resolved = match resolve(profile_dir) {
            Some(path) => path_text(&path),
            None => given.clone(),
        };
        let (profile, profile_paths) = if let (Some(given), Some(resolved)) = (given, resolved) {
            (Some(resolved.clone()), BTreeSet::from([given, resolved]))
        } else {
            (None, BTreeSet::new())
        };
        Self {
            id: TrackerId::next(),
            profile,
            profile_arguments: profile_paths
                .iter()
                .map(|path| format!(" {PROFILE_FLAG} {path}"))
                .collect(),
            profile_paths,
            owner_pid: i64::from(owner_pid),
            policy,
            members: Started::new(),
        }
    }

    #[must_use]
    pub fn tracking(&self) -> bool {
        !self.members.is_empty()
    }

    pub fn adopt(&mut self, table: &impl ProcessTable) {
        let _ = self.survey(table);
    }

    #[must_use]
    pub fn classify(&self, records: &[ProcessRecord]) -> Membership {
        let mut members = self.members.clone();
        self.split(records, &mut members)
    }

    fn split(&self, records: &[ProcessRecord], known: &mut Started) -> Membership {
        let live = live(records);
        let mut roots = Vec::new();
        for record in live.values() {
            if !self.launches_profile(record) {
                continue;
            }
            let Some(lineage) = self.lineage_below_owner(record, &live) else {
                continue;
            };
            for ancestor in lineage {
                known.insert(ancestor.pid, ancestor.started.clone());
            }
            roots.push(record.pid);
        }
        roots.extend(still_running(&live, known).iter().map(|record| record.pid));
        grow_tree(&live, known, roots);
        let members = still_running(&live, known);
        let strangers = live
            .values()
            .filter(|record| {
                self.launches_profile(record)
                    && !members.iter().any(|member| member.pid == record.pid)
            })
            .map(|record| (*record).clone())
            .collect();
        Membership {
            members: members.into_iter().cloned().collect(),
            strangers,
        }
    }

    pub fn begin_close(
        &mut self,
        lease: &ProfileLease,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> Result<GracefulWindow, CloseRefused> {
        let window = self.graceful_window(lease, clock)?;
        if self.survey(table).is_err() && !self.tracking() {
            return Err(CloseRefused::Unsurveyed);
        }
        Ok(window)
    }

    pub fn begin_close_scratch(
        &mut self,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> Result<GracefulWindow, CloseRefused> {
        let window = GracefulWindow {
            tracker: self.id,
            deadline: clock.now() + self.policy.graceful_timeout,
            claim: ClaimId::next(),
        };
        if self.survey(table).is_err() && !self.tracking() {
            return Err(CloseRefused::Unsurveyed);
        }
        Ok(window)
    }

    pub fn close(
        &mut self,
        lease: &ProfileLease,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> Result<CloseOutcome, CloseRefused> {
        let window = self.graceful_window(lease, clock)?;
        self.finish_close(window, table, clock)
    }

    pub fn finish_close(
        &mut self,
        window: GracefulWindow,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> Result<CloseOutcome, CloseRefused> {
        if window.tracker != self.id {
            return Err(CloseRefused::ForeignWindow);
        }
        let left = window.deadline.saturating_sub(clock.now());
        let phase = if self.await_exit(left, table, clock) {
            Some(ClosePhase::Graceful)
        } else if self.escalate(
            Signal::Terminate,
            self.policy.terminate_timeout,
            table,
            clock,
        ) {
            Some(ClosePhase::Terminate)
        } else if self.escalate(Signal::Kill, self.policy.kill_timeout, table, clock) {
            Some(ClosePhase::Kill)
        } else {
            None
        };
        let (Some(phase), Some(profile)) = (phase, &self.profile) else {
            return Ok(CloseOutcome::Stuck);
        };
        let proof = ExitProof::of(profile.clone(), window.claim);
        self.members.clear();
        Ok(CloseOutcome::Exited { proof, phase })
    }

    pub fn reap_leftovers(
        &self,
        authority: &Authority,
        executable: &Path,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> Result<LeftoversCleared, ProfileGuardError> {
        let (Some(claim), Some(profile)) = (authority.claim_id(), &self.profile) else {
            return Err(ProfileGuardError::ProfileInUse);
        };
        let permitted = || authority.permits_reaping(profile);
        if self.reap(permitted, executable, table, clock) {
            Ok(LeftoversCleared::of(profile.clone(), claim))
        } else {
            Err(ProfileGuardError::OutsideBrowser)
        }
    }

    pub(crate) fn reap(
        &self,
        permitted: impl Fn() -> bool,
        executable: &Path,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> bool {
        let Ok(records) = table.snapshot() else {
            return false;
        };
        let live = live(&records);
        let Some(roots) = self.leftover_roots(&live, executable) else {
            return false;
        };
        if roots.is_empty() {
            return true;
        }
        if !permitted() {
            return false;
        }
        let mut known: Started = roots
            .iter()
            .map(|record| (record.pid, record.started.clone()))
            .collect();
        grow_tree(
            &live,
            &mut known,
            roots.iter().map(|record| record.pid).collect(),
        );
        self.terminate_leftovers(&mut known, &permitted, table, clock)
    }

    fn graceful_window(
        &self,
        lease: &ProfileLease,
        clock: &impl Clock,
    ) -> Result<GracefulWindow, CloseRefused> {
        if self.profile.as_deref() != Some(lease.profile()) {
            return Err(CloseRefused::ForeignLease);
        }
        Ok(GracefulWindow {
            tracker: self.id,
            deadline: clock.now() + self.policy.graceful_timeout,
            claim: lease.claim_id(),
        })
    }

    fn survey(&mut self, table: &impl ProcessTable) -> Result<Membership, ProcessTableError> {
        let records = table.snapshot()?;
        let mut members = std::mem::take(&mut self.members);
        let membership = self.split(&records, &mut members);
        self.members = members;
        Ok(membership)
    }

    fn await_exit(
        &mut self,
        timeout: Duration,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> bool {
        let deadline = clock.now() + timeout;
        loop {
            if self.survey(table).is_ok_and(|survey| survey.is_clear()) {
                return true;
            }
            let remaining = deadline.saturating_sub(clock.now());
            if remaining.is_zero() {
                return false;
            }
            clock.sleep(self.policy.poll_interval.min(remaining));
        }
    }

    fn escalate(
        &mut self,
        signal: Signal,
        timeout: Duration,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> bool {
        let Ok(survey) = self.survey(table) else {
            return false;
        };
        if survey.members.is_empty() {
            return survey.is_clear();
        }
        for record in &survey.members {
            table.send(&record.key(), signal);
        }
        self.await_exit(timeout, table, clock)
    }

    fn leftover_roots<'a>(
        &self,
        live: &Live<'a>,
        executable: &Path,
    ) -> Option<Vec<&'a ProcessRecord>> {
        self.profile.as_ref()?;
        let given = path_text(executable)?;
        let resolved = match resolve(executable) {
            Some(path) => path_text(&path)?,
            None => given.clone(),
        };
        let executables = [given, resolved];
        let ambiguous = executables
            .iter()
            .chain(&self.profile_paths)
            .any(|path| path.contains(is_space));
        let mut roots = Vec::new();
        for record in live.values() {
            if !self.launches_profile(record) {
                continue;
            }
            if self.descends_from_owner(record, live)? {
                continue;
            }
            if ambiguous {
                return None;
            }
            if !is_pinned_browser(record, &executables) || !self.names_profile_exactly(record) {
                continue;
            }
            if !is_orphan(record, live) {
                return None;
            }
            roots.push(*record);
        }
        Some(roots)
    }

    fn terminate_leftovers(
        &self,
        known: &mut Started,
        permitted: &impl Fn() -> bool,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> bool {
        let stages = [
            (Signal::Terminate, self.policy.terminate_timeout),
            (Signal::Kill, self.policy.kill_timeout),
        ];
        for (signal, timeout) in stages {
            let Ok(tree) = leftover_tree(known, table) else {
                return false;
            };
            if tree.is_empty() {
                return true;
            }
            if !permitted() {
                return false;
            }
            for record in &tree {
                table.send(&record.key(), signal);
            }
            if self.leftovers_exited(known, timeout, table, clock) {
                return true;
            }
        }
        false
    }

    fn leftovers_exited(
        &self,
        known: &mut Started,
        timeout: Duration,
        table: &impl ProcessTable,
        clock: &impl Clock,
    ) -> bool {
        let deadline = clock.now() + timeout;
        loop {
            if leftover_tree(known, table).is_ok_and(|tree| tree.is_empty()) {
                return true;
            }
            let remaining = deadline.saturating_sub(clock.now());
            if remaining.is_zero() {
                return false;
            }
            clock.sleep(self.policy.poll_interval.min(remaining));
        }
    }

    fn launches_profile(&self, record: &ProcessRecord) -> bool {
        self.profile_arguments.iter().any(|argument| {
            record.command.ends_with(argument.as_str())
                || record.command.contains(&format!("{argument} "))
        })
    }

    fn names_profile_exactly(&self, record: &ProcessRecord) -> bool {
        split_fields(&record.command, usize::MAX)
            .windows(2)
            .any(|pair| match pair {
                [flag, path] => *flag == PROFILE_FLAG && self.profile_paths.contains(*path),
                _ => false,
            })
    }

    fn lineage_below_owner<'a>(
        &self,
        record: &ProcessRecord,
        live: &Live<'a>,
    ) -> Option<Vec<&'a ProcessRecord>> {
        let mut lineage = Vec::new();
        let mut parent_pid = record.parent_pid;
        for _depth in 0..MAX_LINEAGE_DEPTH {
            if parent_pid == self.owner_pid {
                return Some(lineage);
            }
            let parent = live.get(&parent_pid)?;
            lineage.push(*parent);
            parent_pid = parent.parent_pid;
        }
        None
    }

    fn descends_from_owner(&self, record: &ProcessRecord, live: &Live<'_>) -> Option<bool> {
        let mut parent_pid = record.parent_pid;
        for _depth in 0..MAX_LINEAGE_DEPTH {
            if parent_pid == self.owner_pid {
                return Some(true);
            }
            match live.get(&parent_pid) {
                Some(parent) if parent_pid > INIT_PID => parent_pid = parent.parent_pid,
                Some(_) | None => return Some(false),
            }
        }
        None
    }
}

fn leftover_tree(
    known: &mut Started,
    table: &impl ProcessTable,
) -> Result<Vec<ProcessRecord>, ProcessTableError> {
    let records = table.snapshot()?;
    let live = live(&records);
    let roots = still_running(&live, known)
        .iter()
        .map(|record| record.pid)
        .collect();
    Ok(grow_tree(&live, known, roots)
        .into_iter()
        .cloned()
        .collect())
}

fn is_pinned_browser(record: &ProcessRecord, executables: &[String]) -> bool {
    executables.iter().any(|path| {
        record.command == *path
            || record
                .command
                .strip_prefix(path.as_str())
                .is_some_and(|rest| rest.starts_with(' '))
    })
}

fn is_orphan(record: &ProcessRecord, live: &Live<'_>) -> bool {
    record.parent_pid <= INIT_PID || !live.contains_key(&record.parent_pid)
}

#[cfg(test)]
mod scratch_tests {
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::table::ProcessKey;

    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed))
        }

        fn sleep(&self, duration: Duration) {
            self.0.fetch_add(
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
        }
    }

    struct FakeTable {
        records: Mutex<Vec<ProcessRecord>>,
        immune: Vec<(i64, Signal)>,
        sent: Mutex<Vec<(i64, Signal)>>,
    }

    impl crate::table::sealed::Sealed for FakeTable {}

    impl ProcessTable for FakeTable {
        fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
            Ok(self.records.lock().unwrap().clone())
        }

        fn send(&self, process: &ProcessKey, signal: Signal) {
            self.sent.lock().unwrap().push((process.pid(), signal));
            if !self.immune.contains(&(process.pid(), signal)) {
                self.records
                    .lock()
                    .unwrap()
                    .retain(|record| record.pid != process.pid());
            }
        }
    }

    #[test]
    fn scratch_close_escalates_and_exits_without_a_lease() {
        let policy = ShutdownPolicy::new(
            Duration::from_millis(20),
            Duration::from_millis(20),
            Duration::from_millis(20),
            Duration::from_millis(10),
        )
        .unwrap();
        let profile = Path::new("/tmp/scratch-test/profile");
        let table = FakeTable {
            records: Mutex::new(vec![ProcessRecord {
                pid: 500,
                parent_pid: 100,
                started: "t0".into(),
                command: format!("/firefox -no-remote -profile {}", profile.display()),
                defunct: false,
            }]),
            immune: vec![(500, Signal::Terminate)],
            sent: Mutex::new(Vec::new()),
        };

        let clock = ManualClock(AtomicU64::new(0));
        let mut processes = BrowserProcesses::new(profile, 100, policy);
        processes.adopt(&table);
        let window = processes.begin_close_scratch(&table, &clock).unwrap();
        let outcome = processes.finish_close(window, &table, &clock).unwrap();

        assert!(matches!(
            outcome,
            CloseOutcome::Exited {
                phase: ClosePhase::Kill,
                ..
            }
        ));
        assert_eq!(
            *table.sent.lock().unwrap(),
            vec![(500, Signal::Terminate), (500, Signal::Kill)]
        );
        assert!(!processes.tracking());
    }

    #[test]
    fn close_scratch_reports_stuck_when_process_survives_kill() {
        let policy = ShutdownPolicy::new(
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(5),
        )
        .unwrap();
        let profile = Path::new("/tmp/scratch-stuck/profile");
        let table = FakeTable {
            records: Mutex::new(vec![ProcessRecord {
                pid: 501,
                parent_pid: 100,
                started: "t0".into(),
                command: format!("/firefox -no-remote -profile {}", profile.display()),
                defunct: false,
            }]),
            immune: vec![(501, Signal::Terminate), (501, Signal::Kill)],
            sent: Mutex::new(Vec::new()),
        };

        let clock = ManualClock(AtomicU64::new(0));
        let mut processes = BrowserProcesses::new(profile, 100, policy);
        processes.adopt(&table);
        let window = processes.begin_close_scratch(&table, &clock).unwrap();
        let outcome = processes.finish_close(window, &table, &clock).unwrap();

        assert!(matches!(outcome, CloseOutcome::Stuck));
    }
}
