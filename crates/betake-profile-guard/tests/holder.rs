#![cfg(test)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use rustix::fs::{FlockOperation, Mode, OFlags, fcntl_lock, open};

const HOLDER: &str = env!("CARGO_BIN_EXE_betake-profile-holder");

struct Started {
    child: Child,
    line: String,
}

fn start(arguments: &[&Path]) -> Started {
    let mut child = Command::new(HOLDER)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    Started { child, line }
}

fn lock_path(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("profile-holder-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    path
}

fn lockable(path: &Path) -> bool {
    let descriptor = open(path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).unwrap();
    fcntl_lock(&descriptor, FlockOperation::NonBlockingLockExclusive).is_ok()
}

#[test]
fn a_holder_is_ready_until_its_input_closes() {
    let mut started = start(&[Path::new("-profile"), Path::new("/nowhere")]);

    assert_eq!(started.line, "ready\n");
    assert!(started.child.try_wait().unwrap().is_none());
    drop(started.child.stdin.take());
    assert!(started.child.wait().unwrap().success());
}

#[test]
fn a_locking_holder_keeps_the_lock_from_other_processes_until_it_leaves() {
    let path = lock_path("held");
    let mut started = start(&[Path::new("--lock"), &path]);

    let while_held = lockable(&path);
    drop(started.child.stdin.take());
    let left = started.child.wait().unwrap();

    assert_eq!(started.line, "ready\n");
    assert!(!while_held);
    assert!(left.success());
    assert!(lockable(&path));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_lock_another_process_holds_fails_the_holder_before_it_is_ready() {
    let path = lock_path("taken");
    let mut first = start(&[Path::new("--lock"), &path]);

    let second = start(&[Path::new("--lock"), &path]);
    let mut second_child = second.child;

    assert_eq!(first.line, "ready\n");
    assert_eq!(second.line, "");
    assert!(!second_child.wait().unwrap().success());
    drop(first.child.stdin.take());
    assert!(first.child.wait().unwrap().success());
    fs::remove_file(&path).unwrap();
}
