use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use serde_json::Value;

use super::support::{
    Holder, Workspace, acquire, dead_pid, exit_proof, own_pid, own_start, private_directory, probe,
    repository_root,
};
use crate::error::ProfileGuardError;
use crate::host::hostname;
use crate::native_lock::native_lock_is_safe;
use crate::record::AuthorityRecord;

const ENCODING_ROOT: &str = "/tmp/betake-root";

fn vectors() -> Value {
    let path = repository_root().join("fixtures/profile-guard/authority.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn cases<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
    let cases = vectors[section].as_array().unwrap();
    assert!(!cases.is_empty(), "{section}");
    cases
}

fn filled(space: &Workspace, template: &str) -> String {
    template
        .replace("@PROFILE@", space.profile_dir.to_str().unwrap())
        .replace("@ROOT@", space.root.to_str().unwrap())
        .replace("@HOSTNAME@", &hostname().unwrap())
        .replace("@DEAD_PID@", &dead_pid().to_string())
        .replace("@LIVE_PID@", &own_pid().to_string())
        .replace("@LIVE_START@", &own_start())
}

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn snapshot(path: &Path) -> (u64, u64, u32, Option<Vec<u8>>, Option<String>) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (
        metadata.dev(),
        metadata.ino(),
        metadata.permissions().mode(),
        fs::read(path).ok(),
        fs::read_link(path)
            .ok()
            .map(|target| target.to_str().unwrap().to_owned()),
    )
}

fn install_authority(space: &Workspace, entry: &Value) {
    let path = &space.authority_path;
    let kind = entry["kind"].as_str().unwrap();
    if kind == "directory" {
        private_directory(path).unwrap();
        return;
    }
    let payload = match entry["content_hex"].as_str() {
        Some(hex) => bytes(hex),
        None => filled(space, entry["content"].as_str().unwrap()).into_bytes(),
    };
    if kind == "symlink" {
        symlink(space.install("record-copy.json", &payload, 0o600), path).unwrap();
        return;
    }
    assert_eq!("file", kind);
    let mode = u32::from_str_radix(entry["mode"].as_str().unwrap(), 8).unwrap();
    fs::write(path, payload).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn install_lock(space: &Workspace, name: &str, entry: &Value, holder: &str) -> Option<Holder> {
    let path = space.profile_dir.join(name);
    match entry["kind"].as_str() {
        None => {}
        Some("directory") => private_directory(&path).unwrap(),
        Some("symlink") => {
            symlink(filled(space, entry["target"].as_str().unwrap()), &path).unwrap()
        }
        Some("file") if entry["locked_by_another_process"] == true => {
            return Some(Holder::python(holder, &[&path]).ready());
        }
        Some("file") => fs::write(&path, b"").unwrap(),
        Some(kind) => panic!("unknown lock entry {kind}"),
    }
    None
}

#[test]
fn the_refusal_carries_pythons_code_and_detail() {
    let vectors = vectors();
    let refusal = ProfileGuardError::ProfileInUse;
    assert_eq!(vectors["refusal"]["code"], refusal.code());
    assert_eq!(vectors["refusal"]["detail"], refusal.to_string());
}

#[test]
fn records_are_encoded_as_python_encodes_them() {
    let vectors = vectors();
    for case in cases(&vectors, "encoded_records") {
        let record = AuthorityRecord {
            profile: format!("{ENCODING_ROOT}/{}", case["profile_name"].as_str().unwrap()),
            hostname: case["hostname"].as_str().unwrap().to_owned(),
            pid: case["pid"].as_i64().unwrap(),
            process_start: case["process_start"].as_str().unwrap().to_owned(),
        };
        let expected = case["payload"]
            .as_str()
            .unwrap()
            .replace("@ROOT@", ENCODING_ROOT);
        assert_eq!(
            expected,
            String::from_utf8(record.encode()).unwrap(),
            "{}",
            case["name"]
        );
        assert_eq!(
            Some(record),
            AuthorityRecord::decode(expected.as_bytes()),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn an_existing_authority_is_replaced_or_respected_as_python_does() {
    let vectors = vectors();
    let probe = probe();
    for case in cases(&vectors, "existing_authorities") {
        let name = &case["name"];
        let space = Workspace::new();
        let entry = &case["entry"];
        if !entry.is_null() {
            install_authority(&space, entry);
        }
        let before = (!entry.is_null()).then(|| snapshot(&space.authority_path));
        let claimed = acquire(&space, &probe);
        match case["outcome"].as_str().unwrap() {
            "claimed" => {
                let lease = claimed.unwrap_or_else(|error| panic!("{name}: {error}"));
                assert!(lease.held(), "{name}");
                let record =
                    AuthorityRecord::decode(&fs::read(&space.authority_path).unwrap()).unwrap();
                assert_eq!(i64::from(own_pid()), record.pid, "{name}");
            }
            "refused" => {
                assert_eq!(
                    Some(ProfileGuardError::ProfileInUse),
                    claimed.err(),
                    "{name}"
                );
                assert_eq!(before, Some(snapshot(&space.authority_path)), "{name}");
            }
            outcome => panic!("{name}: unknown outcome {outcome}"),
        }
    }
}

#[test]
fn firefoxs_own_lock_is_judged_as_python_judges_it() {
    let vectors = vectors();
    let holder = vectors["parent_lock_holder"].as_str().unwrap();
    let probe = probe();
    for case in cases(&vectors, "native_locks") {
        let space = Workspace::new();
        let holders = [
            install_lock(&space, ".parentlock", &case["parent_lock"], holder),
            install_lock(&space, "lock", &case["legacy_lock"], holder),
        ];
        assert_eq!(
            case["safe"],
            native_lock_is_safe(&space.profile_dir, &probe),
            "{}",
            case["name"]
        );
        drop(holders);
    }
}

#[test]
fn a_parent_lock_held_through_fcntl_by_another_process_refuses_the_claim_until_it_exits() {
    let vectors = vectors();
    let holder = vectors["parent_lock_holder"].as_str().unwrap();
    let probe = probe();
    let space = Workspace::new();
    let parent_lock = space.profile_dir.join(".parentlock");
    let locker = Holder::python(holder, &[&parent_lock]).ready();

    let while_locked = acquire(&space, &probe).err();
    let record_left = space.authority_path.exists();
    locker.kill();
    let lease = acquire(&space, &probe).unwrap();

    assert_eq!(Some(ProfileGuardError::ProfileInUse), while_locked);
    assert!(!record_left);
    assert!(lease.held());
    let proof = exit_proof(&space.profile_dir, &lease);
    lease.release(proof).unwrap();
}
