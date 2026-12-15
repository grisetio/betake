use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use betake_webkit::{
    DIRECTORY_VARIABLE, Executable, PINNED_PROTOCOL_JSON, ProtocolDrift, check_protocol_file,
    protocol_path_from_environment,
};
use serde::Deserialize;

const DEV_SHELL_VARIABLE: &str = "DEVENV_ROOT";

#[derive(Debug, Deserialize)]
struct Archive {
    url: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pin {
    revision: String,
    browser_version: String,
    archives: BTreeMap<String, Archive>,
}

fn parse_pin(raw: &str) -> Result<Pin, Box<dyn std::error::Error>> {
    let pin: Pin = serde_json::from_str(raw)?;
    if pin.revision.is_empty() || !pin.revision.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("pin revision is invalid".into());
    }
    if pin.browser_version.is_empty() {
        return Err("pin browserVersion is empty".into());
    }
    if pin.archives.is_empty() {
        return Err("pin archives is empty".into());
    }
    for (platform, archive) in &pin.archives {
        if archive.url.is_empty()
            || archive.sha256.len() != 64
            || !archive.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(format!("pin archive for {platform} is incomplete").into());
        }
    }
    Ok(pin)
}

fn load_pin() -> Result<Pin, Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/pin.json");
    let raw = fs::read_to_string(&path)?;
    parse_pin(&raw)
}

fn pinned_platform(pin: &Pin) -> Option<&'static str> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux64",
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac-x64",
        _ => return None,
    };
    pin.archives.contains_key(platform).then_some(platform)
}

#[test]
fn malformed_pins_are_rejected() {
    for raw in [
        "{}",
        r#"{"revision":"2336","browserVersion":"26.5"}"#,
        r#"{"revision":"2336","browserVersion":"26.5","archives":{}}"#,
        r#"{"revision":"abc","browserVersion":"26.5","archives":{"linux-arm64":{"url":"https://example.test/a.zip","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#,
        r#"{"revision":"2336","browserVersion":"","archives":{"linux-arm64":{"url":"https://example.test/a.zip","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#,
        r#"{"revision":"2336","browserVersion":"26.5","archives":{"linux-arm64":{"url":"https://example.test/a.zip","sha256":"short"}}}"#,
    ] {
        assert!(
            parse_pin(raw).is_err(),
            "expected malformed pin to fail: {raw}"
        );
    }
}

#[test]
fn the_tracked_pin_is_well_formed() {
    let pin = load_pin().unwrap();
    assert!(pin.archives.contains_key("linux-arm64"));
    assert!(pin.archives.contains_key("linux64"));
}

#[test]
fn a_modified_protocol_file_fails_the_drift_check() {
    let dir = std::env::temp_dir().join(format!("betake-webkit-drift-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("protocol.json");
    fs::write(&copy, PINNED_PROTOCOL_JSON).unwrap();
    assert_eq!(Ok(()), check_protocol_file(&copy));

    let mut altered = PINNED_PROTOCOL_JSON.to_owned();
    altered.push('\n');
    fs::write(&copy, altered).unwrap();
    assert!(matches!(
        check_protocol_file(&copy),
        Err(ProtocolDrift::Mismatch { .. })
    ));

    let missing = dir.join("missing.json");
    assert_eq!(
        Err(ProtocolDrift::Read {
            path: missing.clone(),
            kind: io::ErrorKind::NotFound,
        }),
        check_protocol_file(&missing)
    );
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn the_installed_webkit_matches_the_pinned_protocol_file() {
    let Some(executable) = Executable::from_environment().unwrap() else {
        if std::env::var_os(DEV_SHELL_VARIABLE).is_some() {
            let pin = load_pin().unwrap();
            if let Some(platform) = pinned_platform(&pin) {
                panic!(
                    "the dev shell sets no {DIRECTORY_VARIABLE} on {platform}, which the pin covers"
                );
            }
        }
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no WebKit");
        return;
    };
    assert!(executable.path().is_file());
    let protocol = protocol_path_from_environment().unwrap();
    check_protocol_file(&protocol).unwrap();
}
