use std::fs::{DirBuilder, File};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NOTICE: &str = "live-web is now betake and this name stopped working on 2026-11-25; run the same command with betake\n";
const DIRECTORY_ATTEMPTS: u32 = 100;

struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    fn create(test: &str) -> io::Result<Self> {
        let mut nonce = [0_u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let nonce = u64::from_ne_bytes(nonce);
        for attempt in 0..DIRECTORY_ATTEMPTS {
            let path = std::env::temp_dir().join(format!(
                "betake-former-name-{test}-{}-{nonce:016x}-{attempt}",
                std::process::id()
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn former_name_link(directory: &PrivateDirectory) -> io::Result<PathBuf> {
    let link = directory.path().join("live-web");
    symlink(env!("CARGO_BIN_EXE_betake"), &link)?;
    Ok(link)
}

#[test]
fn the_former_name_prints_the_notice_and_exits_2_whatever_it_is_given() {
    let directory = PrivateDirectory::create("arguments").unwrap();
    let link = former_name_link(&directory).unwrap();
    for arguments in [
        &[][..],
        &["help"][..],
        &["tab", "list"][..],
        &["--bogus"][..],
    ] {
        let output = Command::new(&link)
            .args(arguments)
            .env("BETAKE_SOCKET_PATH", "/nonexistent/broker.sock")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(Some(2), output.status.code(), "{arguments:?}");
        assert_eq!(b"", output.stdout.as_slice(), "{arguments:?}");
        assert_eq!(NOTICE.as_bytes(), output.stderr.as_slice(), "{arguments:?}");
    }
}

#[test]
fn another_name_runs_betake() {
    let output = Command::new(env!("CARGO_BIN_EXE_betake"))
        .arg("--bogus")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(Some(2), output.status.code());
    assert_ne!(NOTICE.as_bytes(), output.stderr.as_slice());
}
