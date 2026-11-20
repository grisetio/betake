use std::cell::Cell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::support::{Workspace, dead_pid, private_directory, probe};
use crate::authority::Authority;
use crate::error::ProfileGuardError;
use crate::host::hostname;
use crate::probe::ProcessProbe;
use crate::proof::ExitProof;
use crate::record::AuthorityRecord;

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
    let lease = Authority::claim(&space.profile_dir, &space.authority_path, &probe)
        .unwrap()
        .verify(&probe)
        .unwrap();
    let replacement = dead_owner(&space);
    let replacement_file = space.install("replacement.json", &replacement, 0o600);
    let replacement_identity = identity(&replacement_file);
    fs::rename(&replacement_file, &space.authority_path).unwrap();
    let lost = lease.held();

    lease
        .release(ExitProof::for_test(&space.profile_dir).unwrap())
        .unwrap();

    assert!(!lost);
    assert_eq!(replacement, fs::read(&space.authority_path).unwrap());
    assert_eq!(replacement_identity, identity(&space.authority_path));
    let successor = Authority::claim(&space.profile_dir, &space.authority_path, &probe)
        .unwrap()
        .verify(&probe)
        .unwrap();
    successor
        .release(ExitProof::for_test(&space.profile_dir).unwrap())
        .unwrap();
    assert!(!space.authority_path.exists());
}

#[test]
fn a_claim_holds_the_authority_before_firefoxs_lock_is_checked_and_gives_it_up_when_unsafe() {
    let space = Workspace::new();
    let probe = probe();
    private_directory(&space.profile_dir.join(".parentlock")).unwrap();

    let authority = Authority::claim(&space.profile_dir, &space.authority_path, &probe).unwrap();
    let held_after_claim = authority.held();
    let verified = authority.verify(&probe);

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
    let verified = authority.verify(&probe);

    assert!(!held);
    assert_eq!(Some(ProfileGuardError::ProfileInUse), verified.err());
    assert_eq!(b"{}".as_slice(), fs::read(&space.authority_path).unwrap());
}

#[test]
fn a_lease_keeps_its_record_until_a_proof_for_its_own_profile_releases_it() {
    let space = Workspace::new();
    let probe = probe();
    let claim = || {
        Authority::claim(&space.profile_dir, &space.authority_path, &probe)
            .and_then(|authority| authority.verify(&probe))
    };

    drop(claim().unwrap());
    let kept_after_drop = space.authority_path.exists();
    let second_claim = claim().err();
    fs::remove_file(&space.authority_path).unwrap();

    let lease = claim().unwrap();
    let other_profile = space.root.join("other-profile");
    let lease = lease
        .release(ExitProof::for_test(&other_profile).unwrap())
        .unwrap_err();
    let kept_after_foreign_proof = lease.held();
    lease
        .release(ExitProof::for_test(&space.profile_dir).unwrap())
        .unwrap();

    assert!(kept_after_drop);
    assert_eq!(Some(ProfileGuardError::ProfileInUse), second_claim);
    assert!(kept_after_foreign_proof);
    assert!(!space.authority_path.exists());
}
