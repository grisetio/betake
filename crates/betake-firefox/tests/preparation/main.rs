mod install;
mod media_plugins;
mod profile;
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use betake_firefox::extension;
use betake_firefox::preparation::{
    EXTENSION_ID, Platform, PolicyError, PrepareError, Scratch, policies_document, prepare, user_js,
};
use serde_json::{Value, json};
use support::{OwnerOnlyFiles, ROOT, prefs, run_step, texts};

const DEFAULT_MODE: &str = "default";
const CHANGING_PREF: &str = "termsofuse.acceptedDate";
const USER_PREFS: &str = "user.js";
const IDENTITY_SUFFIX: &str = ".source";
const PERMISSION_BITS: u32 = 0o7777;
const OWNER_ONLY_DIRECTORY: u32 = 0o700;

fn vectors(name: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/firefox/preparation")
        .join(name);
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn listed<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn scratch() -> io::Result<Scratch> {
    let parent = fs::canonicalize(std::env::temp_dir())?;
    Scratch::create(&OwnerOnlyFiles, &parent).map_err(io::Error::other)
}

fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.permissions().mode() & PERMISSION_BITS)
}

struct Machine {
    default_directory: String,
    default_file: String,
    privileged: bool,
}

fn machine() -> io::Result<Machine> {
    let scratch = scratch()?;
    let (directory, file, closed) = (
        scratch.path().join("directory"),
        scratch.path().join("file"),
        scratch.path().join("closed"),
    );
    fs::create_dir(&directory)?;
    fs::write(&file, "")?;
    fs::create_dir(&closed)?;
    fs::set_permissions(&closed, Permissions::from_mode(0o000))?;
    let machine = Machine {
        default_directory: format!("{:03o}", mode(&directory)?),
        default_file: format!("{:03o}", mode(&file)?),
        privileged: fs::read_dir(&closed).is_ok(),
    };
    scratch.remove();
    Ok(machine)
}

fn make_removable(directory: &Path) -> io::Result<()> {
    fs::set_permissions(directory, Permissions::from_mode(OWNER_ONLY_DIRECTORY))?;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            make_removable(&entry.path())?;
        }
    }
    Ok(())
}

fn rooted(root: &Path, text: &str) -> String {
    text.replace(&root.display().to_string(), ROOT)
}

fn unrooted(root: &Path, text: &str) -> String {
    text.replace(ROOT, &root.display().to_string())
}

fn write(root: &Path, entries: &[Value]) -> io::Result<()> {
    for entry in entries {
        let path = root.join(entry["path"].as_str().unwrap_or_default());
        let content = |key: &str| unrooted(root, entry[key].as_str().unwrap_or_default());
        if entry["kind"] == "dir" {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if entry["kind"] == "link" {
            symlink(content("target"), &path)?;
        } else {
            fs::write(&path, content("text"))?;
        }
    }
    for entry in entries.iter().rev() {
        if let Some(mode) = entry["mode"].as_str() {
            let path = root.join(entry["path"].as_str().unwrap_or_default());
            let mode = u32::from_str_radix(mode, 8).map_err(io::Error::other)?;
            fs::set_permissions(&path, Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

fn remove(root: &Path, names: &[Value]) -> io::Result<()> {
    for name in names {
        let path = root.join(name.as_str().unwrap_or_default());
        if fs::symlink_metadata(&path)?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn paths_below(directory: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            paths_below(&entry.path(), found)?;
        }
        found.push(entry.path());
    }
    Ok(())
}

fn identity_executable(record: &[u8]) -> Option<String> {
    let record: Value = serde_json::from_slice(record).ok()?;
    let [app, inode, size, modified] = record.as_array()?.as_slice() else {
        return None;
    };
    let app = Path::new(app.as_str()?);
    [Platform::Macos, Platform::Linux]
        .into_iter()
        .find_map(|platform| {
            let executable = app.join(platform.executable());
            let found = fs::metadata(&executable).ok()?;
            let nanoseconds = found.mtime() * 1_000_000_000 + found.mtime_nsec();
            (inode.as_u64() == Some(found.ino())
                && size.as_u64() == Some(found.size())
                && modified.as_i64() == Some(nanoseconds))
            .then(|| executable.display().to_string())
        })
}

fn snapshot(root: &Path) -> io::Result<Vec<Value>> {
    let mut found = Vec::new();
    paths_below(root, &mut found)?;
    found.sort();
    found
        .iter()
        .map(|path| {
            let name = path.strip_prefix(root).unwrap_or(path).display().to_string();
            let kind = fs::symlink_metadata(path)?.file_type();
            if kind.is_symlink() {
                let target = fs::read_link(path)?.display().to_string();
                return Ok(json!({"path": name, "kind": "link", "target": rooted(root, &target)}));
            }
            let mode = format!("{:03o}", mode(path)?);
            if kind.is_dir() {
                return Ok(json!({"path": name, "kind": "dir", "mode": mode}));
            }
            let content = fs::read(path)?;
            let archive = format!("{EXTENSION_ID}.xpi");
            if path.file_name().is_some_and(|file| *file == *archive) && content == extension::archive() {
                return Ok(json!({"path": name, "kind": "archive", "mode": mode}));
            }
            if name.ends_with(IDENTITY_SUFFIX)
                && let Some(executable) = identity_executable(&content)
            {
                let executable = rooted(root, &executable);
                return Ok(
                    json!({"path": name, "kind": "identity", "mode": mode, "executable": executable}),
                );
            }
            let text = rooted(root, &String::from_utf8_lossy(&content));
            Ok(json!({"path": name, "kind": "file", "mode": mode, "text": text}))
        })
        .collect()
}

fn on_this_machine(tree: &[Value], machine: &Machine) -> Vec<Value> {
    tree.iter()
        .cloned()
        .map(|mut entry| {
            if entry["mode"] == DEFAULT_MODE {
                entry["mode"] = Value::from(if entry["kind"] == "dir" {
                    machine.default_directory.as_str()
                } else {
                    machine.default_file.as_str()
                });
            }
            entry
        })
        .collect()
}

fn identities(root: &Path) -> io::Result<BTreeMap<String, (u64, i64, i64)>> {
    let mut found = Vec::new();
    paths_below(root, &mut found)?;
    found
        .iter()
        .map(|path| Ok((path, fs::symlink_metadata(path)?)))
        .filter(|found| !matches!(found, Ok((_, found)) if found.is_dir()))
        .map(|found: io::Result<_>| {
            let (path, found) = found?;
            let name = path
                .strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string();
            Ok((name, (found.ino(), found.mtime(), found.mtime_nsec())))
        })
        .collect()
}

fn launched_later(step: &Value) -> Value {
    let mut later = step.clone();
    if let Some(prefs) = later["prepare"]["prefs"].as_array_mut() {
        for pref in prefs {
            if pref[0] == CHANGING_PREF {
                pref[1] = Value::from("1794160099000");
            }
        }
    }
    later
}

#[test]
fn policies_documents_agree_with_python() {
    let vectors = vectors("text.json").unwrap();
    let cases = listed(&vectors, "policies");
    assert!(!cases.is_empty());
    for case in cases {
        let arguments = texts(&case["arguments"]).unwrap();
        let outcome = match policies_document(&arguments) {
            Ok(document) => json!({"payload": String::from_utf8(document.payload()).unwrap()}),
            Err(PolicyError::Misplaced(_)) => json!({"error": null}),
            Err(error @ (PolicyError::Unpaired | PolicyError::NotAPolicy(_))) => {
                json!({"error": error.to_string()})
            }
        };
        let mut expected = case.clone();
        expected.as_object_mut().unwrap().remove("arguments");
        assert_eq!(expected, outcome, "{arguments:?}");
    }
}

#[test]
fn pref_lines_agree_with_python() {
    let vectors = vectors("text.json").unwrap();
    let cases = listed(&vectors, "user_js");
    assert!(!cases.is_empty());
    for case in cases {
        assert_eq!(case["text"], user_js(&prefs(case).unwrap()));
    }
}

#[test]
fn prepared_trees_agree_with_python() {
    let vectors = vectors("trees.json").unwrap();
    let scenarios = listed(&vectors, "scenarios");
    assert!(!scenarios.is_empty());
    let machine = machine().unwrap();
    for scenario in scenarios {
        let name = &scenario["name"];
        if scenario["unprivileged"] == true && machine.privileged {
            continue;
        }
        let scratch = scratch().unwrap();
        let root = scratch.path();
        let mut prepared = None;
        for (number, step) in listed(scenario, "steps").iter().enumerate() {
            if let Some(entries) = step["write"].as_array() {
                write(root, entries).unwrap();
            } else if let Some(names) = step["remove"].as_array() {
                remove(root, names).unwrap();
            } else if let Some(tree) = step["tree"].as_array() {
                assert_eq!(
                    on_this_machine(tree, &machine),
                    snapshot(root).unwrap(),
                    "{name} at step {number}"
                );
            } else {
                let result = run_step(root, step).unwrap();
                assert_eq!(step["result"], result, "{name} at step {number}");
                if step.get("prepare").is_some() {
                    prepared = result.get("executable").map(|_| step);
                }
            }
        }
        if let Some(step) = prepared {
            let before = identities(root).unwrap();
            let again = run_step(root, &launched_later(step)).unwrap();
            assert!(again.get("executable").is_some(), "{name}: {again}");
            let after = identities(root).unwrap();
            let rewritten: BTreeSet<&String> = before
                .keys()
                .chain(after.keys())
                .filter(|name| before.get(*name) != after.get(*name))
                .collect();
            let profile = step["prepare"]["profile"].as_str().unwrap();
            assert_eq!(
                BTreeSet::from([&format!("{profile}/{USER_PREFS}")]),
                rewritten,
                "{name}"
            );
        }
        make_removable(root).unwrap();
        let root = root.to_path_buf();
        scratch.remove();
        assert!(!root.exists(), "{name}");
    }
}

#[test]
fn a_scratch_is_a_fresh_owner_only_directory() {
    let parent = scratch().unwrap();
    let first = Scratch::create(&OwnerOnlyFiles, parent.path()).unwrap();
    let second = Scratch::create(&OwnerOnlyFiles, parent.path()).unwrap();

    assert_ne!(first.path(), second.path());
    assert_eq!(Some(parent.path()), first.path().parent());
    assert_eq!(OWNER_ONLY_DIRECTORY, mode(first.path()).unwrap());
    assert_eq!(first.path().join("profile"), first.profile());
    assert_eq!(first.path().join("home"), first.browser_home());
    parent.remove();
}

#[test]
fn a_private_profile_inside_the_persistent_one_is_refused() {
    let parent = scratch().unwrap();
    let persistent = parent.path().join("persistent");
    fs::create_dir(&persistent).unwrap();
    symlink(&persistent, parent.path().join("linked")).unwrap();

    let installation = || prepare(&OwnerOnlyFiles, &persistent).unwrap();

    let inside = Scratch::at(parent.path().join("linked/scratch"));
    let refused = inside.claim_profile(&OwnerOnlyFiles, installation());
    let outside = Scratch::at(parent.path().join("scratch"));
    let (claimed, carried) = outside
        .claim_profile(&OwnerOnlyFiles, installation())
        .unwrap();

    assert!(matches!(
        refused,
        Err(PrepareError::PrivateProfileInsidePersistent)
    ));
    assert!(!persistent.join("scratch").exists());
    assert_eq!(Vec::<&str>::new(), carried);
    assert_eq!(outside.profile(), claimed.profile().path());
    assert_eq!(OWNER_ONLY_DIRECTORY, mode(&outside.profile()).unwrap());
    parent.remove();
}

#[test]
fn a_moved_persistent_profile_still_refuses_a_private_profile_inside_it() {
    let parent = scratch().unwrap();
    let persistent = parent.path().join("persistent");
    fs::create_dir(&persistent).unwrap();
    let installation = prepare(&OwnerOnlyFiles, &persistent).unwrap();
    let moved = parent.path().join("moved");
    fs::rename(&persistent, &moved).unwrap();
    fs::create_dir(&persistent).unwrap();

    let refused = Scratch::at(moved.join("scratch")).claim_profile(&OwnerOnlyFiles, installation);

    assert!(matches!(
        refused,
        Err(PrepareError::PrivateProfileInsidePersistent)
    ));
    assert!(!moved.join("scratch").exists());
    parent.remove();
}

#[test]
fn claiming_a_held_scratch_follows_its_open_handle_not_a_replaced_path() {
    let outer = scratch().unwrap();
    let persistent = outer.path().join("persistent");
    fs::create_dir(&persistent).unwrap();

    let installation = || prepare(&OwnerOnlyFiles, &persistent).unwrap();
    let held = Scratch::create(&OwnerOnlyFiles, outer.path()).unwrap();
    let original = held.path().to_path_buf();
    let moved_inside = persistent.join("moved-scratch");
    fs::rename(&original, &moved_inside).unwrap();
    fs::create_dir(&original).unwrap();

    let refused = held.claim_profile(&OwnerOnlyFiles, installation());
    assert!(matches!(
        refused,
        Err(PrepareError::PrivateProfileInsidePersistent)
    ));
    assert!(!moved_inside.join("profile").exists());
    assert!(!original.join("profile").exists());

    let moved_outside = outer.path().join("moved-outside");
    fs::rename(&moved_inside, &moved_outside).unwrap();
    let (_, _) = held.claim_profile(&OwnerOnlyFiles, installation()).unwrap();
    assert!(moved_outside.join("profile").is_dir());
    assert!(!original.join("profile").exists());

    let equal = Scratch::create(&OwnerOnlyFiles, outer.path()).unwrap();
    let equal_installation = prepare(&OwnerOnlyFiles, &equal.profile()).unwrap();
    let refused_equal = equal.claim_profile(&OwnerOnlyFiles, equal_installation);
    assert!(matches!(
        refused_equal,
        Err(PrepareError::PrivateProfileInsidePersistent)
    ));
    outer.remove();
}

#[test]
fn a_scratch_is_removed_from_the_directories_it_made_not_their_replacements() {
    let outer = scratch().unwrap();
    let parent = outer.path().join("parent");
    fs::create_dir(&parent).unwrap();

    let in_moved_parent = Scratch::create(&OwnerOnlyFiles, &parent).unwrap();
    let name = in_moved_parent.path().file_name().unwrap().to_owned();
    fs::write(in_moved_parent.path().join("made"), "made").unwrap();
    let moved_parent = outer.path().join("moved-parent");
    fs::rename(&parent, &moved_parent).unwrap();
    fs::create_dir_all(parent.join(&name)).unwrap();
    fs::write(parent.join(&name).join("kept"), "unrelated").unwrap();
    in_moved_parent.remove();

    assert!(!moved_parent.join(&name).exists());
    assert_eq!(
        "unrelated",
        fs::read_to_string(parent.join(&name).join("kept")).unwrap()
    );

    let replaced = Scratch::create(&OwnerOnlyFiles, &parent).unwrap();
    let made = replaced.path().to_path_buf();
    fs::write(made.join("made"), "made").unwrap();
    let moved = outer.path().join("moved-scratch");
    fs::rename(&made, &moved).unwrap();
    fs::create_dir(&made).unwrap();
    fs::write(made.join("kept"), "unrelated").unwrap();
    replaced.remove();

    assert_eq!("unrelated", fs::read_to_string(made.join("kept")).unwrap());
    assert_eq!(0, fs::read_dir(&moved).unwrap().count());
    outer.remove();
}

#[test]
fn a_retired_scratch_keeps_its_files_under_a_stopped_name() {
    let parent = scratch().unwrap();
    let mut scratch = Scratch::create(&OwnerOnlyFiles, parent.path()).unwrap();
    let started = scratch.path().to_path_buf();
    fs::write(started.join("kept"), "kept").unwrap();

    scratch.retire();
    let retired = scratch.path().to_path_buf();
    scratch.retire();

    assert_eq!(
        format!("{}.stopped", started.display()),
        retired.display().to_string()
    );
    assert_eq!(retired, scratch.path());
    assert!(!started.exists());
    assert_eq!("kept", fs::read_to_string(retired.join("kept")).unwrap());

    scratch.remove();
    assert!(!retired.exists());

    let mut replaced = Scratch::create(&OwnerOnlyFiles, parent.path()).unwrap();
    let replaced_path = replaced.path().to_path_buf();
    let moved = parent.path().join("moved-before-retire");
    fs::rename(&replaced_path, &moved).unwrap();
    fs::create_dir(&replaced_path).unwrap();
    fs::write(replaced_path.join("unrelated"), "unrelated").unwrap();

    replaced.retire();
    assert_eq!(replaced_path, replaced.path());
    assert_eq!(
        "unrelated",
        fs::read_to_string(replaced_path.join("unrelated")).unwrap()
    );
    assert!(
        !parent
            .path()
            .join(format!(
                "{}.stopped",
                replaced_path.file_name().unwrap().to_string_lossy()
            ))
            .exists()
    );
    parent.remove();
}

#[test]
fn only_macos_resets_the_access_lists_of_a_scratch() {
    let scratch = Scratch::at("/scratch/tmp1");

    assert_eq!(
        Some(vec![
            "/bin/chmod".into(),
            "-RN".into(),
            "/scratch/tmp1".into()
        ]),
        scratch.access_list_reset(Platform::Macos)
    );
    assert_eq!(None, scratch.access_list_reset(Platform::Linux));
}
