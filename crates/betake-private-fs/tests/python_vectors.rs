use std::error::Error;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use betake_private_fs::{PrivateDir, PrivateFsError, WriteOnce};
use rustix::fs::{Mode, RawMode};
use rustix::process::umask;
use serde_json::{Value, json};

type Checked<T> = Result<T, Box<dyn Error>>;

const PERMISSION_BITS: u32 = 0o7777;
const OWNER_READ: u32 = 0o400;
const OWNER_SEARCH: u32 = 0o100;

fn vectors() -> Checked<Value> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/private-fs/checks.json");
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

fn text<'a>(value: &'a Value, key: &str) -> Checked<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("no text {key} in {value}").into())
}

fn octal(value: &Value, key: &str) -> Checked<u32> {
    Ok(u32::from_str_radix(text(value, key)?, 8)?)
}

fn bytes(value: &Value, key: &str) -> Checked<Vec<u8>> {
    text(value, key)?
        .as_bytes()
        .chunks(2)
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

fn hex(content: &[u8]) -> String {
    content.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn set_mode(path: &Path, mode: u32) -> Checked<()> {
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(mode))?)
}

fn wipe(path: &Path) -> Checked<()> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if !metadata.is_dir() {
        return Ok(fs::remove_file(path)?);
    }
    set_mode(path, 0o700)?;
    for entry in fs::read_dir(path)? {
        wipe(&entry?.path())?;
    }
    Ok(fs::remove_dir(path)?)
}

fn build(tree: &[Value], root: &Path) -> Checked<()> {
    wipe(root)?;
    fs::create_dir_all(root)?;
    for entry in tree {
        let path = root.join(text(entry, "path")?);
        match text(entry, "kind")? {
            "directory" => fs::create_dir(&path)?,
            "file" => fs::write(&path, bytes(entry, "content_hex")?)?,
            "symlink" => symlink(text(entry, "target")?, &path)?,
            kind => return Err(format!("unknown kind {kind}").into()),
        }
    }
    for entry in tree.iter().rev() {
        if text(entry, "kind")? != "symlink" {
            set_mode(&root.join(text(entry, "path")?), octal(entry, "mode")?)?;
        }
    }
    Ok(())
}

fn listed(root: &Path, directory: &Path, entries: &mut Vec<Value>) -> Checked<()> {
    let mut paths = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    for path in paths {
        let name = path.strip_prefix(root)?.to_string_lossy().into_owned();
        let metadata = fs::symlink_metadata(&path)?;
        let mode = metadata.mode() & PERMISSION_BITS;
        if metadata.is_symlink() {
            let target = fs::read_link(&path)?.to_string_lossy().into_owned();
            entries.push(json!({"path": name, "kind": "symlink", "target": target}));
        } else if metadata.is_dir() {
            entries.push(json!({"path": name, "kind": "directory", "mode": format!("{mode:04o}")}));
            if mode & OWNER_READ != 0 && mode & OWNER_SEARCH != 0 {
                listed(root, &path, entries)?;
            }
        } else {
            let content = if mode & OWNER_READ == 0 {
                Vec::new()
            } else {
                fs::read(&path)?
            };
            entries.push(json!({
                "path": name,
                "kind": "file",
                "mode": format!("{mode:04o}"),
                "content_hex": hex(&content),
            }));
        }
    }
    Ok(())
}

fn split(path: &Path) -> Checked<(&Path, &Path)> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok((parent, Path::new(name))),
        (_, _) => Err(format!("no parent and name in {}", path.display()).into()),
    }
}

fn run(operation: &Value, root: &Path) -> Checked<Result<&'static str, PrivateFsError>> {
    let path = root.join(text(operation, "path")?);
    let (parent, name) = split(&path)?;
    Ok(match text(operation, "kind")? {
        "verify_directory" => PrivateDir::verify(&path).map(|_| "ok"),
        "verify_file" => PrivateDir::verify(parent)
            .and_then(|directory| directory.read(name))
            .map(|_| "ok"),
        "ensure_directory" => PrivateDir::ensure(&path).map(|_| "ok"),
        "write_once" => {
            let payload = bytes(operation, "payload_hex")?;
            PrivateDir::ensure(parent)
                .and_then(|directory| directory.write_once(name, &payload))
                .map(|written| match written {
                    WriteOnce::Installed => "installed",
                    WriteOnce::AlreadyPresent => "kept",
                })
        }
        "replace" => {
            let payload = bytes(operation, "payload_hex")?;
            PrivateDir::ensure(parent)
                .and_then(|directory| directory.replace(name, &payload))
                .map(|()| "ok")
        }
        kind => return Err(format!("unknown operation {kind}").into()),
    })
}

fn scratch(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("betake-private-fs")
        .join(name)
}

fn use_recorded_umask(vectors: &Value) -> Checked<()> {
    let recorded = RawMode::from_str_radix(text(vectors, "umask")?, 8)?;
    umask(Mode::from_raw_mode(recorded));
    Ok(())
}

#[test]
fn every_check_and_write_agrees_with_python() {
    let vectors = vectors().unwrap();
    use_recorded_umask(&vectors).unwrap();
    let placeholder = text(&vectors, "root").unwrap();
    let cases = vectors["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = text(case, "name").unwrap();
        let root = scratch(name);
        build(case["tree"].as_array().unwrap(), &root).unwrap();

        let outcome = match run(&case["operation"], &root).unwrap() {
            Ok(result) => json!({"result": result}),
            Err(refusal) => {
                let rooted = refusal
                    .to_string()
                    .replace(&*root.to_string_lossy(), placeholder);
                json!({"error": rooted})
            }
        };
        assert_eq!(case["outcome"], outcome, "{name}");

        let mut after = Vec::new();
        listed(&root, &root, &mut after).unwrap();
        assert_eq!(case["after"], Value::Array(after), "{name}");
        wipe(&root).unwrap();
    }
}

#[test]
fn a_verified_file_is_read_as_written() {
    let vectors = vectors().unwrap();
    use_recorded_umask(&vectors).unwrap();
    let root = scratch("read-back");
    wipe(&root).unwrap();

    let directory = PrivateDir::ensure(root.join("private")).unwrap();
    directory.replace("record.json", b"first\n").unwrap();
    assert_eq!(b"first\n".to_vec(), directory.read("record.json").unwrap());
    directory.replace("record.json", b"second\n").unwrap();
    assert_eq!(b"second\n".to_vec(), directory.read("record.json").unwrap());
    for name in ["", ".", "..", "inner/record.json", "/record.json"] {
        assert!(
            matches!(
                directory.replace(name, b"escaped\n"),
                Err(PrivateFsError::NotAFileName(_))
            ),
            "{name}"
        );
    }
    wipe(&root).unwrap();
}

#[test]
fn a_symlink_swapped_in_for_a_checked_directory_is_not_followed() {
    let vectors = vectors().unwrap();
    use_recorded_umask(&vectors).unwrap();
    let root = scratch("swapped-directory");
    wipe(&root).unwrap();
    let checked = root.join("private");
    let moved = root.join("moved");
    let decoy = root.join("decoy");

    let directory = PrivateDir::ensure(&checked).unwrap();
    PrivateDir::ensure(&decoy)
        .unwrap()
        .replace("record.json", b"decoy\n")
        .unwrap();
    fs::rename(&checked, &moved).unwrap();
    symlink(&decoy, &checked).unwrap();

    directory.replace("record.json", b"replaced\n").unwrap();
    assert_eq!(
        WriteOnce::Installed,
        directory.write_once("once.json", b"once\n").unwrap()
    );
    assert_eq!(
        b"replaced\n".to_vec(),
        directory.read("record.json").unwrap()
    );
    assert_eq!(
        b"replaced\n".to_vec(),
        fs::read(moved.join("record.json")).unwrap()
    );
    assert_eq!(
        b"once\n".to_vec(),
        fs::read(moved.join("once.json")).unwrap()
    );
    assert_eq!(
        b"decoy\n".to_vec(),
        fs::read(decoy.join("record.json")).unwrap()
    );
    assert_eq!(1, fs::read_dir(&decoy).unwrap().count());
    assert!(matches!(
        PrivateDir::verify(&checked),
        Err(PrivateFsError::DirectoryNotPrivate(_))
    ));
    assert!(matches!(
        PrivateDir::ensure(&checked),
        Err(PrivateFsError::NotADirectory(_))
    ));
    wipe(&root).unwrap();
}

#[test]
fn a_trailing_separator_or_dot_does_not_follow_a_directory_symlink() {
    let vectors = vectors().unwrap();
    use_recorded_umask(&vectors).unwrap();
    let root = scratch("trailing-spellings");
    wipe(&root).unwrap();
    let real = root.join("real");
    fs::create_dir_all(&real).unwrap();
    set_mode(&real, 0o755).unwrap();
    symlink(&real, root.join("alias")).unwrap();

    for spelling in ["alias/", "alias/.", "alias//./"] {
        let path = PathBuf::from(format!("{}/{spelling}", root.display()));
        let ensured = PrivateDir::ensure(&path);
        let verified = PrivateDir::verify(&path);
        let mode = fs::metadata(&real).unwrap().mode() & 0o7777;
        assert!(
            matches!(&ensured, Err(PrivateFsError::NotADirectory(found)) if *found == root.join("alias")),
            "{spelling}: {ensured:?}"
        );
        assert!(
            matches!(verified, Err(PrivateFsError::DirectoryNotPrivate(_))),
            "{spelling}"
        );
        assert_eq!(0o755, mode, "{spelling}");
    }
    wipe(&root).unwrap();
}

#[test]
fn a_directory_another_user_owns_is_refused_before_its_mode_changes() {
    let me = rustix::process::geteuid();
    if me.is_root() {
        return;
    }
    let foreign: Vec<&Path> = ["/", "/nix/store", "/root", "/private/var/root"]
        .map(Path::new)
        .into_iter()
        .filter(|path| {
            fs::symlink_metadata(path)
                .is_ok_and(|found| found.is_dir() && found.uid() != me.as_raw())
        })
        .collect();
    if foreign.is_empty() {
        return;
    }
    for path in foreign {
        let before = fs::symlink_metadata(path).unwrap().mode();
        let ensured = PrivateDir::ensure(path);
        let after = fs::symlink_metadata(path).unwrap().mode();
        assert!(
            matches!(&ensured, Err(PrivateFsError::DirectoryNotPrivate(found)) if found == path),
            "{}: {ensured:?}",
            path.display()
        );
        assert_eq!(before, after, "{}", path.display());
    }
}

#[test]
fn one_of_many_racing_writers_installs_and_the_rest_keep_its_bytes() {
    let vectors = vectors().unwrap();
    use_recorded_umask(&vectors).unwrap();
    let root = scratch("racing-writers");
    wipe(&root).unwrap();
    let directory = PrivateDir::ensure(root.join("private")).unwrap();
    let payloads: Vec<Vec<u8>> = (0..16u8).map(|writer| vec![writer; 4096]).collect();

    let written: Vec<WriteOnce> = std::thread::scope(|scope| {
        let writers: Vec<_> = payloads
            .iter()
            .map(|payload| scope.spawn(|| directory.write_once("record.json", payload)))
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap().unwrap())
            .collect()
    });

    let winners: Vec<&Vec<u8>> = payloads
        .iter()
        .zip(&written)
        .filter(|(_, written)| **written == WriteOnce::Installed)
        .map(|(payload, _)| payload)
        .collect();
    assert_eq!(1, winners.len());
    assert_eq!(*winners[0], directory.read("record.json").unwrap());
    let names: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(vec!["record.json"], names);
    wipe(&root).unwrap();
}
