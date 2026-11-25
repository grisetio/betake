use std::io;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const NOTICE: &str = "live-web is now betake and this name stopped working on 2026-11-25; run the same command with betake\n";

fn former_name_link(test: &str) -> io::Result<PathBuf> {
    let directory =
        std::env::temp_dir().join(format!("betake-former-name-{}-{test}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let link = directory.join("live-web");
    let _ = std::fs::remove_file(&link);
    symlink(env!("CARGO_BIN_EXE_betake"), &link)?;
    Ok(link)
}

#[test]
fn the_former_name_prints_the_notice_and_exits_2_whatever_it_is_given() {
    let link = former_name_link("arguments").unwrap();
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
    std::fs::remove_dir_all(link.parent().unwrap()).unwrap();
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
