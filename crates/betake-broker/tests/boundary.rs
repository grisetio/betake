use std::path::Path;
use std::process::{Command, Stdio};

const CASES: &str = include_str!("../../../boundary/broker/rust-cases");

#[test]
fn the_rust_broker_passes_the_broker_boundary_cases_it_serves() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new("python");
    command.args([
        "-m",
        "unittest",
        "discover",
        "-s",
        "boundary/broker",
        "-t",
        ".",
        "-q",
        "-b",
    ]);
    for case in CASES.lines() {
        command.args([
            "-k",
            &format!("*.BrokerCases.test_{}", case.replace('-', "_")),
        ]);
    }
    let output = command
        .current_dir(&root)
        .env("BETAKE_BROKER_BIN", env!("CARGO_BIN_EXE_betake-broker"))
        .stdin(Stdio::null())
        .output()
        .expect("python starts");
    let shown = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{shown}");
    assert!(
        shown.contains(&format!("Ran {} tests", CASES.lines().count())),
        "{shown}"
    );
}
