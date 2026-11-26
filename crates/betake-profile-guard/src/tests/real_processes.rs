use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::support::{Holder, Workspace, acquire, fast_policy, private_directory, probe};
use crate::authority::{Authority, ProfileLease};
use crate::clock::{Clock, SystemClock};
use crate::error::ProfileGuardError;
use crate::probe::{ProcessProbe, SystemProbe, run_ps};
use crate::processes::{BrowserProcesses, CloseOutcome, ClosePhase, CloseRefused, ShutdownPolicy};
use crate::python::strip;
use crate::table::{
    PROCESS_COLUMNS, ProcessKey, ProcessRecord, ProcessTable, ProcessTableError, PsProcessTable,
    Signal, sealed::Sealed,
};

const LEAVES_WHEN_ASKED: &str = "import sys;print('ready',flush=True);sys.stdin.read()";
const IGNORES_TERMINATE: &str = "import signal,sys;signal.signal(signal.SIGTERM,signal.SIG_IGN);\
print('ready',flush=True);sys.stdin.read()";
const TERMINATE: i32 = 15;
const KILL: i32 = 9;
const FRENCH: &str = "fr_FR.UTF-8";
const PS_THAT_CLOSES_ITS_OUTPUT_AND_STAYS: &str =
    "#!/bin/sh\necho $$ > \"$0.pid\"\nexec >&-\nexec /bin/sleep 30\n";
const PS_THAT_LISTS_NOTHING: &str = "#!/bin/sh\nexit 0\n";

struct OnlySpawned<T> {
    table: T,
    spawned: BTreeSet<i64>,
    sent: RefCell<Vec<(i64, Signal)>>,
}

impl<T: ProcessTable> OnlySpawned<T> {
    fn over(table: T, spawned: &[&Holder]) -> Self {
        Self {
            table,
            spawned: spawned.iter().map(|child| pid(child)).collect(),
            sent: RefCell::new(Vec::new()),
        }
    }

    fn sent(&self) -> Vec<(i64, Signal)> {
        let mut sent = self.sent.borrow().clone();
        sent.sort_unstable();
        sent
    }
}

impl<T: ProcessTable> Sealed for OnlySpawned<T> {}

impl<T: ProcessTable> ProcessTable for OnlySpawned<T> {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
        self.table.snapshot()
    }

    fn send(&self, process: &ProcessKey, signal: Signal) {
        assert!(
            self.spawned.contains(&process.pid()),
            "a signal was addressed to {process:?}, which this test did not start"
        );
        self.sent.borrow_mut().push((process.pid(), signal));
        self.table.send(process, signal);
    }
}

struct FirstListing<'a, T> {
    first: RefCell<Option<Vec<ProcessRecord>>>,
    table: &'a T,
}

impl<'a, T: ProcessTable> FirstListing<'a, T> {
    fn then(first: Vec<ProcessRecord>, table: &'a T) -> Self {
        Self {
            first: RefCell::new(Some(first)),
            table,
        }
    }
}

impl<T: ProcessTable> Sealed for FirstListing<'_, T> {}

impl<T: ProcessTable> ProcessTable for FirstListing<'_, T> {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
        match self.first.borrow_mut().take() {
            Some(first) => Ok(first),
            None => self.table.snapshot(),
        }
    }

    fn send(&self, process: &ProcessKey, signal: Signal) {
        self.table.send(process, signal);
    }
}

fn pid(child: &Holder) -> i64 {
    i64::from(child.pid())
}

fn real_table(spawned: &[&Holder]) -> OnlySpawned<PsProcessTable> {
    OnlySpawned::over(PsProcessTable::from_process_environment(), spawned)
}

fn browser_child(space: &Workspace, script: &str) -> Holder {
    Holder::python(script, &[Path::new("-profile"), &space.profile_dir]).ready()
}

fn patient_policy() -> ShutdownPolicy {
    ShutdownPolicy::new(
        Duration::from_millis(300),
        Duration::from_millis(1500),
        Duration::from_secs(5),
        Duration::from_millis(20),
    )
    .unwrap()
}

fn tracked(space: &Workspace, policy: ShutdownPolicy) -> BrowserProcesses {
    BrowserProcesses::new(&space.profile_dir, std::process::id(), policy)
}

#[test]
fn a_close_terminates_the_tree_kills_the_child_that_ignores_it_and_frees_the_lease() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let mut obedient = browser_child(&space, LEAVES_WHEN_ASKED);
    let mut stubborn = browser_child(&space, IGNORES_TERMINATE);
    let table = real_table(&[&obedient, &stubborn]);
    let clock = SystemClock::new();
    let mut processes = tracked(&space, patient_policy());

    let window = processes.begin_close(&lease, &table, &clock).unwrap();
    let tracking_before = processes.tracking();
    let outcome = processes.finish_close(window, &table, &clock).unwrap();

    assert!(tracking_before);
    let CloseOutcome::Exited { proof, phase } = outcome else {
        panic!("the children survived the close");
    };
    assert_eq!(ClosePhase::Kill, phase);
    let mut expected = vec![
        (pid(&obedient), Signal::Terminate),
        (pid(&stubborn), Signal::Terminate),
        (pid(&stubborn), Signal::Kill),
    ];
    expected.sort_unstable();
    assert_eq!(expected, table.sent());
    assert_eq!(Some(TERMINATE), obedient.exit().signal());
    assert_eq!(Some(KILL), stubborn.exit().signal());
    assert!(!processes.tracking());
    assert!(lease.release(proof).is_ok());
    assert!(!space.authority_path.exists());
}

#[test]
fn a_child_that_leaves_when_asked_ends_the_close_without_a_signal() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let mut child = browser_child(&space, LEAVES_WHEN_ASKED);
    let table = real_table(&[&child]);
    let clock = SystemClock::new();
    let mut processes = tracked(&space, patient_policy());

    let window = processes.begin_close(&lease, &table, &clock).unwrap();
    child.close_input();
    let left = child.exit();
    let outcome = processes.finish_close(window, &table, &clock).unwrap();

    assert!(left.success());
    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Graceful,
            ..
        }
    ));
    assert_eq!(Vec::<(i64, Signal)>::new(), table.sent());
}

#[test]
fn a_child_that_stays_is_terminated() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let mut child = browser_child(&space, LEAVES_WHEN_ASKED);
    let table = real_table(&[&child]);
    let mut processes = tracked(&space, patient_policy());

    let outcome = processes
        .close(&lease, &table, &SystemClock::new())
        .unwrap();

    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Terminate,
            ..
        }
    ));
    assert_eq!(vec![(pid(&child), Signal::Terminate)], table.sent());
    assert_eq!(Some(TERMINATE), child.exit().signal());
}

#[test]
fn a_pid_now_held_by_a_process_with_another_start_is_not_signalled() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let mut child = Holder::python(LEAVES_WHEN_ASKED, &[]).ready();
    let table = real_table(&[&child]);
    let now = table
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|record| record.pid == pid(&child))
        .unwrap();
    let earlier = ProcessRecord {
        pid: pid(&child),
        parent_pid: i64::from(std::process::id()),
        started: "Thu Jan 1 00:00:00 1970".to_owned(),
        command: format!("/firefox -profile {}", space.profile_dir.display()),
        defunct: false,
    };
    let mut processes = tracked(&space, patient_policy());

    processes.adopt(&FirstListing::then(vec![earlier.clone()], &table));
    let tracking_before = processes.tracking();
    let outcome = processes
        .close(&lease, &table, &SystemClock::new())
        .unwrap();

    assert_ne!(earlier.started, now.started);
    assert!(tracking_before);
    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Graceful,
            ..
        }
    ));
    assert_eq!(Vec::<(i64, Signal)>::new(), table.sent());
    assert!(child.is_running());
}

#[test]
fn a_classified_record_is_neither_tracked_nor_signalled_by_a_close() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let mut child = Holder::python(LEAVES_WHEN_ASKED, &[]).ready();
    let table = real_table(&[&child]);
    let listed = table
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|record| record.pid == pid(&child))
        .unwrap();
    let fabricated = ProcessRecord {
        parent_pid: i64::from(std::process::id()),
        command: format!("/firefox -profile {}", space.profile_dir.display()),
        ..listed
    };
    let mut processes = tracked(&space, patient_policy());

    let survey = processes.classify(std::slice::from_ref(&fabricated));
    let tracking_after_classify = processes.tracking();
    let outcome = processes
        .close(&lease, &table, &SystemClock::new())
        .unwrap();

    assert_eq!(vec![fabricated], survey.members);
    assert!(!tracking_after_classify);
    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Graceful,
            ..
        }
    ));
    assert_eq!(Vec::<(i64, Signal)>::new(), table.sent());
    assert!(child.is_running());
}

#[test]
fn without_ps_nothing_is_signalled_and_no_proof_or_clearance_is_returned() {
    let space = Workspace::new();
    let mut child = browser_child(&space, LEAVES_WHEN_ASKED);
    let nowhere = space.root.join("no-ps");
    private_directory(&nowhere).unwrap();
    let table = OnlySpawned::over(
        PsProcessTable::with_ps(nowhere.join("ps"), std::env::vars_os()),
        &[&child],
    );
    let clock = SystemClock::new();
    let mut processes = tracked(&space, fast_policy());
    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe()).unwrap();
    let lease = ProfileLease::unbacked(space.profile_dir.to_str().unwrap());

    let listed = table.snapshot();
    let began = processes.begin_close(&lease, &table, &clock);
    let outcome = processes.close(&lease, &table, &clock).unwrap();
    let cleared = processes.reap_leftovers(&authority, &space.root.join("firefox"), &table, &clock);

    assert_eq!(Err(ProcessTableError), listed);
    assert_eq!(Some(CloseRefused::Unsurveyed), began.err());
    assert!(matches!(outcome, CloseOutcome::Stuck));
    assert_eq!(Some(ProfileGuardError::OutsideBrowser), cleared.err());
    assert_eq!(Vec::<(i64, Signal)>::new(), table.sent());
    assert!(child.is_running());
}

#[test]
fn a_ps_first_on_the_path_does_not_hide_a_live_child_from_a_close() {
    let space = Workspace::new();
    let directory = space.root.join("forged");
    private_directory(&directory).unwrap();
    space.install("forged/ps", PS_THAT_LISTS_NOTHING.as_bytes(), 0o700);
    let mut search = vec![directory];
    search.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let forged_path = std::env::join_paths(search).unwrap();
    let environment = || {
        std::env::vars_os()
            .filter(|(name, _)| name != "PATH")
            .chain([(OsString::from("PATH"), forged_path.clone())])
    };
    let lease = acquire(&space, &probe()).unwrap();
    let mut child = browser_child(&space, LEAVES_WHEN_ASKED);
    let table = OnlySpawned::over(PsProcessTable::new(environment()), &[&child]);
    let mut processes = tracked(&space, patient_policy());

    let found_by_path = Command::new("ps")
        .env("PATH", &forged_path)
        .output()
        .unwrap();
    let listed = table.snapshot().unwrap();
    let outcome = processes
        .close(&lease, &table, &SystemClock::new())
        .unwrap();

    assert!(found_by_path.stdout.is_empty());
    assert!(listed.iter().any(|record| record.pid == pid(&child)));
    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Terminate,
            ..
        }
    ));
    assert_eq!(vec![(pid(&child), Signal::Terminate)], table.sent());
    assert_eq!(Some(TERMINATE), child.exit().signal());
}

#[test]
fn a_french_locale_reads_the_start_that_the_c_locale_prints() {
    let child = Holder::python(LEAVES_WHEN_ASKED, &[]).ready();
    let french = || std::env::vars_os().chain([(OsString::from("LC_ALL"), OsString::from(FRENCH))]);
    let printed = Command::new("ps")
        .args(["-p", &child.pid().to_string(), "-o", "lstart="])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let printed = String::from_utf8(printed.stdout).unwrap();
    let fields: Vec<&str> = printed.split_whitespace().collect();

    let listed = PsProcessTable::new(french())
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|record| record.pid == pid(&child))
        .unwrap();
    let probed = SystemProbe::new(french()).start(i32::try_from(child.pid()).unwrap());

    assert_eq!(5, fields.len());
    assert_eq!(fields.join(" "), listed.started);
    if cfg!(target_os = "macos") {
        assert_eq!(Some(format!("darwin:{}", strip(&printed))), probed);
    }
}

#[test]
fn a_ps_that_closes_its_output_and_stays_is_killed_at_the_deadline() {
    let space = Workspace::new();
    let directory = space.root.join("stays");
    private_directory(&directory).unwrap();
    space.install(
        "stays/ps",
        PS_THAT_CLOSES_ITS_OUTPUT_AND_STAYS.as_bytes(),
        0o700,
    );
    let clock = SystemClock::new();

    let listed = run_ps(
        &directory.join("ps"),
        &["-axwwo", PROCESS_COLUMNS],
        &[],
        Duration::from_secs(2),
    );
    let waited = clock.now();
    let stayed: i32 = strip(&fs::read_to_string(directory.join("ps.pid")).unwrap())
        .parse()
        .unwrap();

    assert_eq!(None, listed);
    assert!(
        waited < Duration::from_secs(10),
        "ps was waited on for {waited:?}"
    );
    assert!(!probe().exists(stayed));
}

#[test]
fn a_signal_for_a_start_the_process_no_longer_has_leaves_it_running() {
    let mut child = Holder::python(LEAVES_WHEN_ASKED, &[]).ready();
    let table = PsProcessTable::from_process_environment();
    let listed = table
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|record| record.pid == pid(&child))
        .unwrap();
    let earlier = ProcessRecord {
        started: "Thu Jan 1 00:00:00 1970".to_owned(),
        ..listed.clone()
    };

    table.send(&earlier.key(), Signal::Kill);
    SystemClock::new().sleep(Duration::from_millis(200));
    let survived = child.is_running();
    table.send(&listed.key(), Signal::Terminate);

    assert!(survived);
    assert_eq!(Some(TERMINATE), child.exit().signal());
}

#[cfg(target_os = "macos")]
#[test]
fn a_profile_outside_ascii_is_recognised_only_under_a_utf8_locale_as_in_python() {
    let ps_under = |locale: &str| {
        PsProcessTable::new(std::env::vars_os().chain([
            (OsString::from("LANG"), OsString::from(locale)),
            (OsString::from("LC_ALL"), OsString::from(locale)),
        ]))
    };
    let space = Workspace::with_profile("profil\u{e9}");
    let mut child = browser_child(&space, LEAVES_WHEN_ASKED);
    let clock = SystemClock::new();
    let portable = OnlySpawned::over(ps_under("C"), &[&child]);
    let french = OnlySpawned::over(ps_under(FRENCH), &[&child]);

    let unseen_lease = acquire(&space, &probe()).unwrap();
    let unseen = tracked(&space, patient_policy())
        .close(&unseen_lease, &portable, &clock)
        .unwrap();
    let CloseOutcome::Exited { proof, phase } = unseen else {
        panic!("a close under the C locale was stuck");
    };
    let released_while_running = unseen_lease.release(proof).is_ok() && child.is_running();
    let seen_lease = acquire(&space, &probe()).unwrap();
    let seen = tracked(&space, patient_policy())
        .close(&seen_lease, &french, &clock)
        .unwrap();

    assert_eq!(ClosePhase::Graceful, phase);
    assert_eq!(Vec::<(i64, Signal)>::new(), portable.sent());
    assert!(released_while_running);
    assert!(matches!(
        seen,
        CloseOutcome::Exited {
            phase: ClosePhase::Terminate,
            ..
        }
    ));
    assert_eq!(vec![(pid(&child), Signal::Terminate)], french.sent());
    assert_eq!(Some(TERMINATE), child.exit().signal());
}
