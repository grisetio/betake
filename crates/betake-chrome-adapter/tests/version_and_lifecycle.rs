#![cfg(test)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use betake_adapter_protocol::types::{
    AdapterError, BrowserMode, Capabilities, Capability, LaunchConfiguration, LaunchFailureCause,
};
use betake_adapter_protocol::{Event, FromAdapter, ops};
use betake_cdp::EXECUTABLE_IN_DIRECTORY;
use betake_chrome_adapter::{EMPTY_IDENTITY_DIGEST, pinned_version};

use crate::support::{AdapterProcess, assert_no_browser_running, processes};

struct FakeChromeDir {
    root: PathBuf,
}

impl FakeChromeDir {
    fn new(name: &str, body: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "betake-chrome-adapter-fake-{}-{name}",
            std::process::id()
        ));
        let executable = root.join(EXECUTABLE_IN_DIRECTORY);
        if let Some(parent) = executable.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nPATH='{}'\nFAKE='{}'\n{body}",
                std::env::var("PATH").unwrap(),
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { root }
    }
}

impl Drop for FakeChromeDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn refuses_a_browser_of_another_version_and_leaves_no_process() {
    let fake = FakeChromeDir::new(
        "wrong-version",
        r#"dd bs=1 count=1 <&3 >/dev/null 2>&1
printf '%s\000' '{"id":1,"result":{"protocolVersion":"1.3","product":"Chrome/1.0.0.0","revision":"deadbeef","userAgent":"","jsVersion":""}}' >&4
exec sleep 1000
"#,
    );
    let mut adapter = AdapterProcess::spawn(Some(&fake.root));
    let adapter_pid = adapter.pid;

    let FromAdapter::Welcomed(welcome) = adapter.connect().await else {
        panic!("expected welcome");
    };
    assert_eq!(welcome.engine.name, "chrome");
    assert_eq!(welcome.engine.version, pinned_version());
    assert_eq!(
        Some(welcome.capabilities),
        Capabilities::new([Capability::Core])
    );
    assert_eq!(
        adapter.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None
        })
    );

    let (events, started) = adapter.call(ops::Start {}).await;
    assert_eq!(events, []);
    let Err(AdapterError::LaunchFailed(failed)) = started else {
        panic!("expected LaunchFailed, got {started:?}");
    };
    assert_eq!(failed.cause, LaunchFailureCause::BrowserVersionMismatch);
    assert!(failed.detail.contains(pinned_version()), "{failed:?}");
    assert!(failed.detail.contains("Chrome/1.0.0.0"), "{failed:?}");

    assert_no_browser_running(adapter_pid).await;
    let status = adapter.wait_exit().await;
    assert!(status.success(), "{status:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn start_fails_clearly_when_chrome_directory_variable_is_unset() {
    let mut adapter = AdapterProcess::spawn(None);
    let FromAdapter::Welcomed(_) = adapter.connect().await else {
        panic!("expected welcome");
    };
    adapter.next().await;

    let (_, started) = adapter.call(ops::Start {}).await;
    let Err(AdapterError::LaunchFailed(failed)) = started else {
        panic!("expected LaunchFailed, got {started:?}");
    };
    assert_eq!(failed.cause, LaunchFailureCause::FileMissing);
    assert!(
        failed.detail.contains(betake_cdp::DIRECTORY_VARIABLE),
        "{failed:?}"
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn closing_adapter_input_stops_the_running_fake_browser() {
    let pinned = pinned_version();
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
    let fake = FakeChromeDir::new(
        "matching-version",
        &format!(
            r#"printf '%s %s\n' "$$" "$HOME" > "$FAKE/started"
'{python}' -c '
import json, os
r = os.fdopen(3, "rb", 0)
w = os.fdopen(4, "wb", 0)
buf = bytearray()
while True:
    chunk = r.read(4096)
    if not chunk:
        break
    buf.extend(chunk)
    while b"\0" in buf:
        idx = buf.index(0)
        msg = json.loads(buf[:idx].decode())
        del buf[:idx+1]
        method = msg.get("method")
        if method == "Browser.getVersion":
            res = {{"protocolVersion":"1.3","product":"Chrome/{pinned}","revision":"abc","userAgent":"","jsVersion":""}}
        else:
            res = {{}}
        w.write(json.dumps({{"id": msg["id"], "result": res}}).encode() + b"\0")
' &
exec sleep 1000
"#
        ),
    );
    let mut adapter = AdapterProcess::spawn(Some(&fake.root));
    let adapter_pid = adapter.pid;
    adapter.connect().await;
    adapter.next().await;

    let (events, started) = adapter.call(ops::Start {}).await;
    assert_eq!(started, Ok(()));
    assert_eq!(
        events,
        [Event::LaunchConfiguration {
            configuration: Some(LaunchConfiguration {
                browser_mode: BrowserMode::Headless,
                browser_build: format!("chrome-for-testing-{pinned}"),
                addons: Vec::new(),
                identity_digest: EMPTY_IDENTITY_DIGEST.to_owned(),
            })
        }]
    );
    let line = std::fs::read_to_string(fake.root.join("started")).unwrap();
    let (browser_pid, profile) = line.trim_end().split_once(' ').unwrap();
    let browser_pid: u32 = browser_pid.parse().unwrap();
    let profile = PathBuf::from(profile);
    assert!(
        processes()
            .await
            .iter()
            .any(|listed| listed.pid == browser_pid && !listed.zombie())
    );
    assert!(profile.is_dir());

    let status = adapter.wait_exit().await;
    assert!(status.success(), "{status:?}");
    assert_no_browser_running(adapter_pid).await;
    assert!(
        processes()
            .await
            .iter()
            .all(|listed| listed.pid != browser_pid || listed.zombie())
    );
    assert!(!profile.exists());
}
