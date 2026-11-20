use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use betake_protocol::{Object, Value, decode_payload};
use betake_values::{UPLOAD_MAX_BYTES, UPLOAD_MAX_NAME_BYTES, Upload, UploadError, is_within};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("betake-values-{name}-{}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path)?;
        }
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(object: &Object, key: &str) -> Option<String> {
    if let Some(Value::String(text)) = object.get(key) {
        text.to_utf8()
    } else {
        None
    }
}

fn integer(object: &Object, key: &str) -> Option<u64> {
    if let Some(Value::Integer(integer)) = object.get(key) {
        integer.as_str().parse().ok()
    } else {
        None
    }
}

fn objects<'a>(object: &'a Object, key: &str) -> Option<Vec<&'a Object>> {
    let Some(Value::Array(entries)) = object.get(key) else {
        return None;
    };
    entries
        .iter()
        .map(|entry| {
            if let Value::Object(entry) = entry {
                Some(entry)
            } else {
                None
            }
        })
        .collect()
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn build(root: &Path, entry: &Object) -> Option<()> {
    let path = root.join(text(entry, "path")?);
    let built = match text(entry, "kind")?.as_str() {
        "file" => fs::write(&path, decode_hex(&text(entry, "content_hex")?)?).is_ok(),
        "directory" => fs::create_dir(&path).is_ok(),
        "symlink" => std::os::unix::fs::symlink(text(entry, "target")?, &path).is_ok(),
        "fifo" => Command::new("mkfifo")
            .arg(&path)
            .status()
            .is_ok_and(|status| status.success()),
        "sparse" => {
            let size = integer(entry, "size")?;
            File::create(&path)
                .and_then(|file| file.set_len(size))
                .is_ok()
        }
        _ => false,
    };
    built.then_some(())
}

#[test]
fn files_are_read_named_and_refused_as_python_does() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/values/uploads.json");
    let vectors = decode_payload(&fs::read(fixture).unwrap()).unwrap();
    assert_eq!(
        Some(UPLOAD_MAX_BYTES as u64),
        integer(&vectors, "max_bytes")
    );
    assert_eq!(
        Some(UPLOAD_MAX_NAME_BYTES as u64),
        integer(&vectors, "max_name_bytes")
    );
    let scratch = Scratch::new("read").unwrap();
    for entry in objects(&vectors, "layout").unwrap() {
        build(&scratch.0, entry).unwrap();
    }
    let resolved_root = fs::canonicalize(&scratch.0).unwrap();
    let cases = objects(&vectors, "read").unwrap();
    assert!(!cases.is_empty());
    for entry in cases {
        let typed = text(entry, "typed").unwrap();
        let outcome = Upload::read(&scratch.0.join(&typed));
        let Some(name) = text(entry, "name") else {
            assert_eq!(
                text(entry, "error"),
                outcome.err().map(|error| error.to_string()),
                "{typed}"
            );
            continue;
        };
        let upload = outcome.unwrap();
        assert_eq!(name.as_bytes(), upload.name().as_bytes(), "{typed}");
        assert_eq!(
            resolved_root.join(text(entry, "path").unwrap()),
            upload.path(),
            "{typed}"
        );
        assert_eq!(
            text(entry, "content"),
            Some(upload.content_base64()),
            "{typed}"
        );
    }
}

#[test]
fn a_file_at_the_limit_is_read_whole() {
    let scratch = Scratch::new("limit").unwrap();
    let path = scratch.0.join("limit.bin");
    let file = File::create(&path).unwrap();
    file.set_len(UPLOAD_MAX_BYTES as u64).unwrap();
    assert_eq!(
        UPLOAD_MAX_BYTES,
        Upload::read(&path).unwrap().content().len()
    );
    file.set_len(UPLOAD_MAX_BYTES as u64 + 1).unwrap();
    assert!(matches!(Upload::read(&path), Err(UploadError::TooLarge)));
}

#[test]
fn a_path_through_a_link_is_within_the_root_it_resolves_into() {
    let scratch = Scratch::new("within").unwrap();
    let protected = scratch.0.join("protected");
    fs::create_dir(&protected).unwrap();
    fs::write(protected.join("cookies.sqlite"), b"").unwrap();
    std::os::unix::fs::symlink("protected/cookies.sqlite", scratch.0.join("innocent.png")).unwrap();
    let roots = [protected];
    assert!(is_within(&scratch.0.join("innocent.png"), &roots).unwrap());
    assert!(!is_within(&scratch.0.join("protected-not"), &roots).unwrap());
}
