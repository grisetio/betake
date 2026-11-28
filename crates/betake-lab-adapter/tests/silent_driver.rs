#![cfg(test)]

use std::process::{Output, Stdio};
use std::time::Duration;

use betake_lab_adapter::fake::FakeBackend;
use betake_lab_adapter::{ServeError, serve};
use tokio::process::{Child, Command};
use tokio::time::timeout;

const STALLED: Duration = Duration::from_secs(60);

fn driver(script: &str) -> Child {
    Command::new("sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn exited(driver: Child) -> Output {
    timeout(STALLED, driver.wait_with_output())
        .await
        .expect("the driver exits once its input closes")
        .unwrap()
}

async fn drive(
    script: &str,
    within: Duration,
) -> (Option<Result<(), ServeError>>, Output, FakeBackend) {
    let mut driver = driver(script);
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
async fn a_driver_that_never_speaks_fails_the_run_instead_of_stalling_it() {
    let (served, _, _) = drive("exec cat 3>&1 >/dev/null", Duration::from_millis(200)).await;

    assert!(served.is_none());
}
