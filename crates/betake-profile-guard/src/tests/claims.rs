use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::support::{
    FakeClock, FakeTable, Workspace, acquire, dead_pid, exit_proof, private_directory, probe,
    processes_of,
};
use crate::authority::{Authority, FileIdentity, ProfileLease, unlink_if_unchanged};
use crate::error::{ProfileGuardError, ReleaseError};
use crate::host::hostname;
use crate::probe::ProcessProbe;
use crate::processes::{CloseOutcome, ClosePhase, CloseRefused};
use crate::proof::{ExitProof, LeftoversCleared};
use crate::record::AuthorityRecord;
use crate::table::{ProcessRecord, Signal};

fn identity(path: &Path) -> (u64, u64) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.dev(), metadata.ino())
}

fn dead_owner(space: &Workspace) -> Vec<u8> {
    AuthorityRecord {
        profile: space.profile_dir.to_str().unwrap().to_owned(),
        hostname: hostname().unwrap(),
        pid: i64::from(dead_pid()),
        process_start: "unused-start".to_owned(),
    }
    .encode()
}

fn no_leftovers(space: &Workspace, authority: &Authority) -> LeftoversCleared {
    processes_of(&space.profile_dir)
        .reap_leftovers(
            authority,
            &space.root.join("firefox"),
            &FakeTable::default(),
            &FakeClock::default(),
        )
        .unwrap()
}

struct ReplacesTheRecordWhileAsked {
    replacement: PathBuf,
    authority_path: PathBuf,
    replaced: Cell<usize>,
}

impl ProcessProbe for ReplacesTheRecordWhileAsked {
    fn exists(&self, _pid: i32) -> bool {
        if self.replaced.get() == 0 {
            fs::rename(&self.replacement, &self.authority_path).unwrap();
        }
        self.replaced.set(self.replaced.get() + 1);
        false
    }

    fn start(&self, pid: i32) -> Option<String> {
        probe().start(pid)
    }
}

#[test]
fn a_record_replaced_during_the_stale_check_is_kept_and_the_claim_refused() {
    let space = Workspace::new();
    fs::write(&space.authority_path, dead_owner(&space)).unwrap();
    fs::set_permissions(
        &space.authority_path,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let replacement = b"not the authority record";
    let replacing = ReplacesTheRecordWhileAsked {
        replacement: space.install("replacement.json", replacement, 0o600),
        authority_path: space.authority_path.clone(),
        replaced: Cell::new(0),
    };
    let replacement_identity = identity(&replacing.replacement);

    let claimed = Authority::claim(&space.profile_dir, &space.authority_path, &replacing);

    assert_eq!(Some(ProfileGuardError::ProfileInUse), claimed.err());
    assert_eq!(1, replacing.replaced.get());
    assert_eq!(
        replacement.as_slice(),
        fs::read(&space.authority_path).unwrap()
    );
    assert_eq!(replacement_identity, identity(&space.authority_path));
}

#[test]
fn a_release_leaves_a_record_that_replaced_ours_and_a_successor_takes_it_over() {
    let space = Workspace::new();
    let probe = probe();
    let lease = acquire(&space, &probe).unwrap();
    let replacement = dead_owner(&space);
    let replacement_file = space.install("replacement.json", &replacement, 0o600);
    let replacement_identity = identity(&replacement_file);
    fs::rename(&replacement_file, &space.authority_path).unwrap();
    let lost = lease.held();

    let proof = exit_proof(&space.profile_dir, &lease);
    lease.release(proof).unwrap();

    assert!(!lost);
    assert_eq!(replacement, fs::read(&space.authority_path).unwrap());
    assert_eq!(replacement_identity, identity(&space.authority_path));
    let successor = acquire(&space, &probe).unwrap();
    let proof = exit_proof(&space.profile_dir, &successor);
    successor.release(proof).unwrap();
    assert!(!space.authority_path.exists());
}

#[test]
fn a_claim_holds_the_authority_before_firefoxs_lock_is_checked_and_gives_it_up_when_unsafe() {
    let space = Workspace::new();
    let probe = probe();
    private_directory(&space.profile_dir.join(".parentlock")).unwrap();

    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let held_after_claim = authority.held();
    let leftovers = no_leftovers(&space, &authority);
    let verified = authority.verify(leftovers, &probe);

    assert!(held_after_claim);
    assert_eq!(Some(ProfileGuardError::ProfileInUse), verified.err());
    assert!(!space.authority_path.exists());
}

#[test]
fn an_authority_given_up_before_any_launch_removes_its_record() {
    let space = Workspace::new();
    let probe = probe();

    Authority::claim(&space.profile_dir, &space.authority_path, &probe)
        .unwrap()
        .relinquish();
    let dropped = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let existed = space.authority_path.exists();
    drop(dropped);

    assert!(existed);
    assert!(!space.authority_path.exists());
}

#[test]
fn a_claim_whose_record_was_replaced_is_lost_and_cannot_become_a_lease() {
    let space = Workspace::new();
    let probe = probe();
    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let replacement = space.install("replacement.json", b"{}", 0o600);
    fs::rename(&replacement, &space.authority_path).unwrap();

    let held = authority.held();
    let leftovers = no_leftovers(&space, &authority);
    let verified = authority.verify(leftovers, &probe);

    assert!(!held);
    assert_eq!(Some(ProfileGuardError::ProfileInUse), verified.err());
    assert_eq!(b"{}".as_slice(), fs::read(&space.authority_path).unwrap());
}

#[test]
fn a_lease_keeps_its_record_until_a_proof_for_its_own_profile_releases_it() {
    let space = Workspace::new();
    let probe = probe();
    let claim = || acquire(&space, &probe);

    drop(claim().unwrap());
    let kept_after_drop = space.authority_path.exists();
    let second_claim = claim().err();
    fs::remove_file(&space.authority_path).unwrap();

    let lease = claim().unwrap();
    let other_profile = space.root.join("other-profile");
    let foreign = ExitProof::of(other_profile.to_str().unwrap().to_owned(), lease.claim_id());
    let refused = lease.release(foreign).unwrap_err();
    let foreign_refused = matches!(refused.error, ReleaseError::ForeignProof);
    let lease = refused.lease;
    let kept_after_foreign_proof = lease.held();
    let proof = exit_proof(&space.profile_dir, &lease);
    lease.release(proof).unwrap();

    assert!(kept_after_drop);
    assert_eq!(Some(ProfileGuardError::ProfileInUse), second_claim);
    assert!(foreign_refused);
    assert!(kept_after_foreign_proof);
    assert!(!space.authority_path.exists());
}

#[test]
fn leftovers_cleared_for_another_profile_do_not_verify_this_one() {
    let space = Workspace::new();
    let probe = probe();
    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let elsewhere = processes_of(&space.root.join("other-profile"))
        .reap_leftovers(
            &authority,
            &space.root.join("firefox"),
            &FakeTable::default(),
            &FakeClock::default(),
        )
        .unwrap();

    let verified = authority.verify(elsewhere, &probe);

    assert_eq!(Some(ProfileGuardError::ProfileInUse), verified.err());
    assert!(!space.authority_path.exists());
}

#[test]
fn a_proof_for_an_earlier_lease_does_not_release_a_later_one_on_the_same_profile() {
    let space = Workspace::new();
    let probe = probe();
    let earlier = acquire(&space, &probe).unwrap();
    let earlier_proof = exit_proof(&space.profile_dir, &earlier);
    drop(earlier);
    fs::remove_file(&space.authority_path).unwrap();
    let later = acquire(&space, &probe).unwrap();

    let later = later.release(earlier_proof).unwrap_err().lease;
    let kept = later.held();
    let proof = exit_proof(&space.profile_dir, &later);
    later.release(proof).unwrap();

    assert!(kept);
    assert!(!space.authority_path.exists());
}

fn orphaned_browser(space: &Workspace, profile: &Path) -> ProcessRecord {
    ProcessRecord {
        pid: 500,
        parent_pid: 1,
        started: "Thu Jan 1 00:00:00 1970".to_owned(),
        command: format!(
            "{} -profile {}",
            space.root.join("firefox").display(),
            profile.display()
        ),
        defunct: false,
    }
}

#[test]
fn an_authority_for_one_profile_does_not_reap_the_leftovers_of_another() {
    let space = Workspace::new();
    let probe = probe();
    let other_profile = space.root.join("other-profile");
    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let other_authority = Authority::claim(
        &other_profile,
        &space.root.join("runtime/other-authority.json"),
        &probe,
    )
    .unwrap();
    let refused_table = FakeTable::default();
    refused_table.put([orphaned_browser(&space, &other_profile)]);
    let reaped_table = FakeTable::default();
    reaped_table.put([orphaned_browser(&space, &other_profile)]);
    let reap = |authority: &Authority, table: &FakeTable| {
        processes_of(&other_profile).reap_leftovers(
            authority,
            &space.root.join("firefox"),
            table,
            &FakeClock::default(),
        )
    };

    let refused = reap(&authority, &refused_table);
    let reaped = reap(&other_authority, &reaped_table);

    assert_eq!(Some(ProfileGuardError::OutsideBrowser), refused.err());
    assert_eq!(Vec::<(i64, Signal)>::new(), *refused_table.sent.borrow());
    assert!(refused_table.records.borrow().contains_key(&500));
    assert!(reaped.is_ok());
    assert_eq!(vec![(500, Signal::Terminate)], *reaped_table.sent.borrow());
}

#[test]
fn a_profile_path_that_is_not_utf8_never_matches_its_lossy_spelling() {
    let space = Workspace::new();
    let unreadable = space.root.join(OsStr::from_bytes(b"profil\xff"));
    let lossy = space.root.join("profil\u{fffd}");
    let table = FakeTable::default();
    table.put([
        ProcessRecord {
            pid: 400,
            parent_pid: i64::from(std::process::id()),
            ..orphaned_browser(&space, &lossy)
        },
        orphaned_browser(&space, &lossy),
    ]);
    let lease = ProfileLease::unbacked(lossy.to_str().unwrap());
    let mut processes = processes_of(&unreadable);

    let outcome = processes.close(&lease, &table, &FakeClock::default());
    let cleared = processes.reap(
        || true,
        &space.root.join("firefox"),
        &table,
        &FakeClock::default(),
    );

    assert_eq!(Some(CloseRefused::ForeignLease), outcome.err());
    assert!(!cleared);
    assert_eq!(Vec::<(i64, Signal)>::new(), *table.sent.borrow());
    assert_eq!(
        vec![400, 500],
        table.records.borrow().keys().copied().collect::<Vec<_>>()
    );
}

fn owned_browser(profile: &Path) -> ProcessRecord {
    ProcessRecord {
        pid: 600,
        parent_pid: i64::from(std::process::id()),
        started: "Thu Jan 1 00:00:00 1970".to_owned(),
        command: format!("/firefox -profile {}", profile.display()),
        defunct: false,
    }
}

#[test]
fn a_window_opened_by_one_tracker_does_not_finish_a_close_on_another_for_the_same_profile() {
    let space = Workspace::new();
    let table = FakeTable::default();
    table.put([owned_browser(&space.profile_dir)]);
    let lease = ProfileLease::unbacked(space.profile_dir.to_str().unwrap());
    let clock = FakeClock::default();
    let mut opener = processes_of(&space.profile_dir);
    let mut other = processes_of(&space.profile_dir);

    let window = opener.begin_close(&lease, &table, &clock).unwrap();
    let finished = other.finish_close(window, &table, &clock);

    assert_eq!(Some(CloseRefused::ForeignWindow), finished.err());
    assert_eq!(Vec::<(i64, Signal)>::new(), *table.sent.borrow());
    assert!(table.records.borrow().contains_key(&600));
}

fn partial_launch(profile: &Path) -> FakeTable {
    let table = FakeTable::default();
    table.put([
        owned_browser(profile),
        ProcessRecord {
            pid: 601,
            parent_pid: 600,
            command: "plugin-container -contentproc".to_owned(),
            ..owned_browser(profile)
        },
    ]);
    table
}

#[test]
fn a_close_that_cannot_survey_an_untracked_launch_refuses_before_the_graceful_step() {
    let space = Workspace::new();
    let table = partial_launch(&space.profile_dir);
    let lease = ProfileLease::unbacked(space.profile_dir.to_str().unwrap());
    let clock = FakeClock::default();
    let mut processes = processes_of(&space.profile_dir);
    table.failing.set(true);

    let refused = processes.begin_close(&lease, &table, &clock);
    let tracking_after_refusal = processes.tracking();
    table.failing.set(false);
    let window = processes.begin_close(&lease, &table, &clock).unwrap();
    table.remove([600]);
    let outcome = processes.finish_close(window, &table, &clock).unwrap();

    assert_eq!(Some(CloseRefused::Unsurveyed), refused.err());
    assert!(!tracking_after_refusal);
    assert!(matches!(
        outcome,
        CloseOutcome::Exited {
            phase: ClosePhase::Terminate,
            ..
        }
    ));
    assert_eq!(vec![(601, Signal::Terminate)], *table.sent.borrow());
}

#[test]
fn a_close_of_a_tracked_launch_opens_its_window_when_the_survey_fails() {
    let space = Workspace::new();
    let table = partial_launch(&space.profile_dir);
    let lease = ProfileLease::unbacked(space.profile_dir.to_str().unwrap());
    let clock = FakeClock::default();
    let mut processes = processes_of(&space.profile_dir);
    processes.adopt(&table);
    table.failing.set(true);

    let began = processes.begin_close(&lease, &table, &clock);

    assert!(began.is_ok());
    assert!(processes.tracking());
}

#[test]
fn a_lease_for_one_profile_neither_begins_nor_runs_a_close_on_another() {
    let space = Workspace::new();
    let other_profile = space.root.join("other");
    private_directory(&other_profile).unwrap();
    let table = FakeTable::default();
    table.put([owned_browser(&other_profile)]);
    let lease = ProfileLease::unbacked(space.profile_dir.to_str().unwrap());
    let clock = FakeClock::default();
    let mut processes = processes_of(&other_profile);

    let began = processes.begin_close(&lease, &table, &clock);
    let tracking_after_begin = processes.tracking();
    let closed = processes.close(&lease, &table, &clock);

    assert_eq!(Some(CloseRefused::ForeignLease), began.err());
    assert!(!tracking_after_begin);
    assert_eq!(Some(CloseRefused::ForeignLease), closed.err());
    assert_eq!(Vec::<(i64, Signal)>::new(), *table.sent.borrow());
    assert!(table.records.borrow().contains_key(&600));
}

#[test]
fn a_browser_executable_that_is_not_utf8_reaps_nothing() {
    let space = Workspace::new();
    let table = FakeTable::default();
    table.put([orphaned_browser(&space, &space.profile_dir)]);
    let executable = space.root.join("firefox");
    let unreadable_executable = space.root.join(OsStr::from_bytes(b"firefox\xff"));
    let processes = processes_of(&space.profile_dir);

    let unreadable = processes.reap(
        || true,
        &unreadable_executable,
        &table,
        &FakeClock::default(),
    );
    let readable = processes.reap(|| true, &executable, &table, &FakeClock::default());

    assert!(!unreadable);
    assert!(readable);
    assert_eq!(vec![(500, Signal::Terminate)], *table.sent.borrow());
}

#[test]
fn a_release_that_cannot_remove_the_record_returns_the_lease_and_proof_for_a_retry() {
    let space = Workspace::new();
    let lease = acquire(&space, &probe()).unwrap();
    let proof = exit_proof(&space.profile_dir, &lease);
    let runtime = space.authority_path.parent().unwrap();

    fs::set_permissions(runtime, Permissions::from_mode(0o500)).unwrap();
    let failed = lease.release(proof).unwrap_err();
    fs::set_permissions(runtime, Permissions::from_mode(0o700)).unwrap();
    let cause = match &failed.error {
        ReleaseError::Unlink(error) => Some(error.kind()),
        ReleaseError::ForeignProof => None,
    };
    let held = failed.lease.held();
    failed.lease.release(failed.proof).unwrap();

    assert_eq!(Some(ErrorKind::PermissionDenied), cause);
    assert!(held);
    assert!(!space.authority_path.exists());
}

#[test]
fn a_contender_past_the_identity_check_unlinks_a_claim_made_after_it_as_python_does() {
    let space = Workspace::new();
    let probe = probe();
    fs::write(&space.authority_path, dead_owner(&space)).unwrap();
    let stale = FileIdentity::of(&fs::symlink_metadata(&space.authority_path).unwrap());
    let mut winner = None;

    let removed = unlink_if_unchanged(&space.authority_path, stale, || {
        fs::remove_file(&space.authority_path).unwrap();
        winner = Some(Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap());
    });
    let winner = winner.unwrap();

    assert!(removed);
    assert!(!winner.held());
    assert!(!space.authority_path.exists());
}
