use std::process::Command;

use betake_cdp::{DIRECTORY_VARIABLE, Executable};

const PIN: &str = include_str!("../../../engine/chrome/pin.json");

#[test]
fn the_chrome_for_testing_the_directory_variable_names_is_the_pinned_version() {
    let Some(executable) = Executable::from_environment().unwrap() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let pin: serde_json::Value = serde_json::from_str(PIN).unwrap();
    let pinned = pin["version"].as_str().unwrap();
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
