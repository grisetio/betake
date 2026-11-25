use std::process::Command;

use betake_cdp::{DIRECTORY_VARIABLE, Executable};

const PIN: &str = include_str!("../../../engine/chrome/pin.json");

const DEV_SHELL_VARIABLE: &str = "DEVENV_ROOT";

fn pinned_platform(pin: &serde_json::Value) -> Option<&'static str> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux64",
        _ => return None,
    };
    pin["archives"].get(platform).map(|_| platform)
}

#[test]
fn the_chrome_for_testing_the_directory_variable_names_is_the_pinned_version() {
    let pin: serde_json::Value = serde_json::from_str(PIN).unwrap();
    let Some(executable) = Executable::from_environment().unwrap() else {
        if let (Some(_), Some(platform)) =
            (std::env::var_os(DEV_SHELL_VARIABLE), pinned_platform(&pin))
        {
            panic!(
                "the dev shell sets no {DIRECTORY_VARIABLE} on {platform}, which the pin covers"
            );
        }
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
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
