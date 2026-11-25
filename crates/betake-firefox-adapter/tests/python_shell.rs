use std::path::Path;
use std::process::{Command, ExitStatus};

fn python(tests: &str) -> std::io::Result<ExitStatus> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    Command::new("python")
        .args(["-m", "tests.firefox_adapter_shell_steps"])
        .args([
            env!("CARGO_BIN_EXE_betake-firefox-adapter"),
            env!("CARGO_BIN_EXE_betake-fake-browser"),
            tests,
        ])
        .current_dir(&repository)
        .env("PYTHONPATH", repository.join("src"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .status()
}

#[test]
fn the_adapter_plans_a_launch_as_python_does() {
    let status = python("LaunchPlanParityTests").unwrap();
    assert!(status.success(), "{status}");
}

#[test]
fn from_asyncio_the_largest_frames_pass_each_way() {
    let status = python("AsyncioFrameTests").unwrap();
    assert!(status.success(), "{status}");
}
