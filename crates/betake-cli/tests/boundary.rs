use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn the_rust_betake_passes_every_cli_boundary_case() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("python")
        .args([
            "-m",
            "unittest",
            "boundary.cli.test_cases.CliCases",
            "-q",
            "-b",
        ])
        .current_dir(&root)
        .env("BETAKE_BIN", env!("CARGO_BIN_EXE_betake"))
        .stdin(Stdio::null())
        .output()
        .expect("python starts");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
