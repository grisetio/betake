#![cfg(test)]

use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use betake_lab_adapter::fake::FakeBackend;
use betake_lab_adapter::{ServeError, serve};
use tokio::process::{Child, Command};
use tokio::time::timeout;

const STALLED: Duration = Duration::from_secs(60);

fn python(arguments: &[&str]) -> Child {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python".into());
    Command::new(python)
        .args(arguments)
        .current_dir(&root)
        .env("PYTHONPATH", root.join("src"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the project's Python runs the driver; run this inside devenv shell")
}

async fn exited(driver: Child) -> Output {
    timeout(STALLED, driver.wait_with_output())
        .await
        .expect("the driver exits once its input closes")
        .unwrap()
}

async fn drive(
    arguments: &[&str],
    within: Duration,
) -> (Option<Result<(), ServeError>>, Output, FakeBackend) {
    let mut driver = python(arguments);
    let backend = FakeBackend::default();
    let served = timeout(
        within,
        serve(
            backend.clone(),
            driver.stdout.take().unwrap(),
            driver.stdin.take().unwrap(),
        ),
    )
    .await;
    (served.ok(), exited(driver).await, backend)
}

#[tokio::test]
async fn the_python_codec_drives_the_core_through_the_adapter_protocol() {
    let (served, finished, backend) = drive(&["-m", "tests.lab_adapter_driver"], STALLED).await;

    let transcript = String::from_utf8_lossy(&finished.stderr);
    println!("{transcript}");
    let served =
        served.unwrap_or_else(|| panic!("the adapter and its driver stalled: {transcript}"));
    assert!(finished.status.success(), "{transcript}");
    served.unwrap();
    assert_eq!(backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test]
async fn a_driver_that_never_speaks_fails_the_run_instead_of_stalling_it() {
    let (served, _, _) = drive(
        &["-c", "import sys; sys.stdin.buffer.read()"],
        Duration::from_millis(200),
    )
    .await;

    assert!(served.is_none());
}

#[tokio::test]
async fn the_driver_gives_up_on_an_adapter_that_never_answers() {
    let mut driver = python(&["-m", "tests.lab_adapter_driver", "0.2"]);
    let silent = (driver.stdin.take(), driver.stdout.take());

    let finished = exited(driver).await;
    drop(silent);

    let transcript = String::from_utf8_lossy(&finished.stderr);
    assert!(!finished.status.success(), "{transcript}");
    assert!(
        transcript.contains("no message from the adapter within 0.2s"),
        "{transcript}"
    );
}
