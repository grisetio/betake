use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use betake_cdp::{DIRECTORY_VARIABLE, Executable};
use serde::Deserialize;

const DEV_SHELL_VARIABLE: &str = "DEVENV_ROOT";

#[derive(Debug, Deserialize)]
struct Archive {
    url: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
struct Pin {
    version: String,
    archives: BTreeMap<String, Archive>,
}

fn parse_pin(raw: &str) -> Result<Pin, Box<dyn std::error::Error>> {
    let pin: Pin = serde_json::from_str(raw)?;
    if pin.version.is_empty() {
        return Err("pin version is empty".into());
    }
    if pin.archives.is_empty() {
        return Err("pin archives is empty".into());
    }
    for (platform, archive) in &pin.archives {
        if archive.url.is_empty() || archive.sha256.is_empty() {
            return Err(format!("pin archive for {platform} is incomplete").into());
        }
    }
    Ok(pin)
}

fn load_pin() -> Result<Pin, Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engine/chrome/pin.json");
    let raw = fs::read_to_string(&path)?;
    parse_pin(&raw)
}

fn pinned_platform(pin: &Pin) -> Option<&'static str> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux64",
        _ => return None,
    };
    pin.archives.contains_key(platform).then_some(platform)
}

#[test]
fn malformed_pins_are_rejected() {
    for raw in [
        "{}",
        r#"{"version":"158.0.8127.88"}"#,
        r#"{"version":"158.0.8127.88","archives":{}}"#,
        r#"{"version":"","archives":{"mac-arm64":{"url":"https://example.test/a.zip","sha256":"abc"}}}"#,
        r#"{"version":"158.0.8127.88","archives":{"mac-arm64":{"url":"","sha256":"abc"}}}"#,
    ] {
        assert!(
            parse_pin(raw).is_err(),
            "expected malformed pin to fail: {raw}"
        );
    }
}

#[test]
fn the_chrome_for_testing_the_directory_variable_names_is_the_pinned_version() {
    let Some(executable) = Executable::from_environment().unwrap() else {
        if std::env::var_os(DEV_SHELL_VARIABLE).is_some() {
            let pin = load_pin().unwrap();
            if let Some(platform) = pinned_platform(&pin) {
                panic!(
                    "the dev shell sets no {DIRECTORY_VARIABLE} on {platform}, which the pin covers"
                );
            }
        }
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let pin = load_pin().unwrap();
    let pinned = pin.version.as_str();
    let output = Command::new(executable.path())
        .arg("--version")
        .env_clear()
        .env("HOME", std::env::temp_dir())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        format!("Google Chrome for Testing {pinned}"),
        String::from_utf8(output.stdout).unwrap().trim_end()
    );
}
