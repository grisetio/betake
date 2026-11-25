#![cfg(test)]

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Command, Stdio};

use betake_lab_adapter::fake::FakeBackend;
use betake_lab_adapter::serve;

#[test]
fn the_python_codec_drives_the_core_through_the_adapter_protocol() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python".into());
    let mut driver = Command::new(python)
        .args(["-m", "tests.lab_adapter_driver"])
        .current_dir(&root)
        .env("PYTHONPATH", root.join("src"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the project's Python runs the driver; run this inside devenv shell");
    let from_driver = File::from(OwnedFd::from(driver.stdout.take().unwrap()));
    let to_driver = File::from(OwnedFd::from(driver.stdin.take().unwrap()));
    let backend = FakeBackend::default();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let served = runtime.block_on(serve(
        backend.clone(),
        tokio::fs::File::from_std(from_driver),
        tokio::fs::File::from_std(to_driver),
    ));
    runtime.shutdown_background();

    let finished = driver.wait_with_output().unwrap();
    let transcript = String::from_utf8_lossy(&finished.stderr);
    println!("{transcript}");
    assert!(finished.status.success(), "{transcript}");
    served.unwrap();
    assert_eq!(backend.calls().last().map(String::as_str), Some("stop"));
}
