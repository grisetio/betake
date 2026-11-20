use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::support::{Holder, Workspace, probe, repository_root};
use crate::authority::Authority;
use crate::error::ProfileGuardError;

const REFUSAL: &str =
    "refused: profile_in_use: browser profile is already in use or has an unsafe lock\n";

const PYTHON_HOLDER: &str = "\
import sys
from pathlib import Path
from betake.profile_lock import ProfileLock
lock = ProfileLock(Path(sys.argv[1]), Path(sys.argv[2]))
lock.acquire()
print('ready', flush=True)
sys.stdin.read()
";

const PYTHON_CLAIMANT: &str = "\
import sys
from pathlib import Path
from betake.profile_lock import ProfileLock
from betake.protocol import ProtocolError
lock = ProfileLock(Path(sys.argv[1]), Path(sys.argv[2]))
try:
    lock.acquire()
except ProtocolError as error:
    print(f'refused: {error}')
else:
    print(Path(sys.argv[2]).read_text())
";

const PYTHON_RECORD_OF_PROCESS: &str = "\
import os, sys
from pathlib import Path
from unittest import mock
from betake.profile_lock import ProfileLock
with mock.patch.object(os, 'getpid', return_value=int(sys.argv[3])):
    ProfileLock(Path(sys.argv[1]), Path(sys.argv[2])).claim()
print(Path(sys.argv[2]).read_text())
";

fn rust_holder(space: &Workspace) -> Holder {
    let example = std::env::current_exe()
        .unwrap()
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("examples/claim_profile");
    let mut command = Command::new(example);
    command.args([&space.profile_dir, &space.authority_path]);
    Holder::start(command)
}

fn python(script: &str, arguments: &[&Path]) -> String {
    let output = Command::new("python3")
        .args(["-c", script])
        .args(arguments)
        .env("PYTHONPATH", repository_root().join("src"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn rust_claim(space: &Workspace) -> Result<String, ProfileGuardError> {
    let probe = probe();
    let lease =
        Authority::claim(&space.profile_dir, &space.authority_path, &probe)?.verify(&probe)?;
    let record = fs::read_to_string(&space.authority_path).unwrap();
    drop(lease);
    Ok(record)
}

fn pid_in(record: &str) -> u64 {
    let document: serde_json::Value = serde_json::from_str(record).unwrap();
    document["pid"].as_u64().unwrap()
}

#[test]
fn a_live_python_holder_refuses_a_rust_claim_and_a_killed_one_is_replaced() {
    let space = Workspace::new();
    let holder =
        Holder::python(PYTHON_HOLDER, &[&space.profile_dir, &space.authority_path]).ready();
    let held = fs::read_to_string(&space.authority_path).unwrap();

    let while_alive = rust_claim(&space);
    let untouched = fs::read_to_string(&space.authority_path).unwrap();
    holder.kill();
    let after_kill = rust_claim(&space).unwrap();

    assert_eq!(Err(ProfileGuardError::ProfileInUse), while_alive);
    assert_eq!(held, untouched);
    assert_eq!(u64::from(std::process::id()), pid_in(&after_kill));
}

#[test]
fn a_live_rust_holder_refuses_a_python_claim_and_a_killed_one_is_replaced() {
    let space = Workspace::new();
    let holder = rust_holder(&space).ready();
    let holder_pid = u64::from(holder.pid());
    let held = fs::read_to_string(&space.authority_path).unwrap();
    let arguments: [&Path; 2] = [&space.profile_dir, &space.authority_path];

    let while_alive = python(PYTHON_CLAIMANT, &arguments);
    let untouched = fs::read_to_string(&space.authority_path).unwrap();
    holder.kill();
    let after_kill = python(PYTHON_CLAIMANT, &arguments);

    assert_eq!(REFUSAL, while_alive);
    assert_eq!(held, untouched);
    assert_eq!(holder_pid, pid_in(&held));
    assert_ne!(holder_pid, pid_in(&after_kill));
}

#[test]
fn the_record_rust_writes_is_the_one_python_writes_for_the_same_process() {
    let space = Workspace::new();
    let mut unresolved = PathBuf::from(&space.profile_dir);
    unresolved.push("../profile/.");
    let python_authority = space.root.join("runtime/python-authority.json");
    let holder = rust_holder(&space).ready();
    let pid = holder.pid().to_string();

    let written_by_python = python(
        PYTHON_RECORD_OF_PROCESS,
        &[&unresolved, &python_authority, Path::new(&pid)],
    );

    assert_eq!(
        fs::read_to_string(&space.authority_path).unwrap() + "\n",
        written_by_python
    );
}

#[test]
fn the_rust_holder_reports_a_refusal_as_python_words_it() {
    let space = Workspace::new();
    let _holder =
        Holder::python(PYTHON_HOLDER, &[&space.profile_dir, &space.authority_path]).ready();

    assert_eq!(REFUSAL, rust_holder(&space).line());
}
