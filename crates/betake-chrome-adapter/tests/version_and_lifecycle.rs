#![cfg(test)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, BrowserMode, Capabilities, Capability, LaunchConfiguration, LaunchFailureCause,
    LoadState, ObservationFailed, ObservationFailure, SnapshotEntry, Tab,
};
use betake_adapter_protocol::{Event, FromAdapter, Outcome, TabId, ops};
use betake_cdp::EXECUTABLE_IN_DIRECTORY;
use betake_chrome_adapter::{EMPTY_IDENTITY_DIGEST, pinned_version};

use crate::support::{AdapterProcess, assert_no_browser_running, processes};

static FAKES: AtomicU64 = AtomicU64::new(0);

struct FakeChromeDir {
    root: PathBuf,
}

impl FakeChromeDir {
    fn new(name: &str, body: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "betake-chrome-adapter-fake-{}-{}-{name}",
            std::process::id(),
            FAKES.fetch_add(1, Ordering::Relaxed)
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
        Capabilities::new([
            Capability::Core,
            Capability::Observe,
            Capability::PageScript,
            Capability::View,
            Capability::Input,
        ])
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
    let scripted = Scripted::new("lingers");
    let fake = &scripted.fake;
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

struct Scripted {
    fake: FakeChromeDir,
}

impl Scripted {
    fn new(scenario: &str) -> Self {
        let fake = FakeChromeDir::new(
            scenario,
            &format!(
                "printf '%s %s\\n' \"$$\" \"$HOME\" > \"$FAKE/started\"\n\
                 exec '{}' '{}' '{scenario}' \"$FAKE/log\" <&3 >&4 3<&- 4>&-\n",
                env!("CARGO_BIN_EXE_betake-scripted-chrome"),
                pinned_version()
            ),
        );
        Self { fake }
    }

    fn logged(&self, method: &str) -> Vec<serde_json::Value> {
        let log = std::fs::read_to_string(self.fake.root.join("log")).unwrap_or_default();
        let written = log.rsplit_once('\n').map_or("", |(written, _)| written);
        written
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|logged| logged["method"] == method)
            .collect()
    }

    fn sent(&self, method: &str) -> Vec<serde_json::Value> {
        self.logged(method)
            .into_iter()
            .map(|logged| logged["params"].clone())
            .collect()
    }

    async fn started(&self) -> AdapterProcess {
        let mut adapter = AdapterProcess::spawn(Some(&self.fake.root));
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
        adapter
    }
}

async fn open_tab(adapter: &mut AdapterProcess, name: &str) -> TabId {
    let tab = TabId::new(name);
    let (_, created) = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().tab_id, tab);
    tab
}

#[tokio::test(flavor = "current_thread")]
async fn a_close_that_outlives_its_deadline_can_be_retried_and_still_disposes_the_context() {
    let scripted = Scripted::new("close-stalls-once");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;

    let stalled = adapter.send(
        ops::CloseTab {
            tab_id: tab.clone(),
        },
        300,
    );
    let (_, expired) = adapter.finish(&stalled).await;
    assert!(expired.is_err(), "{expired:?}");
    assert!(scripted.sent("Target.disposeBrowserContext").is_empty());

    let (_, closed) = adapter.call(ops::CloseTab { tab_id: tab }).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        scripted.sent("Target.disposeBrowserContext"),
        [serde_json::json!({"browserContextId": "C1"})]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn a_popup_attached_while_its_opener_closes_keeps_its_context() {
    let scripted = Scripted::new("popup-while-closing");
    let mut adapter = scripted.started().await;
    let opener = open_tab(&mut adapter, "tab-1").await;

    let (mut events, closed) = adapter
        .call(ops::CloseTab {
            tab_id: opener.clone(),
        })
        .await;
    assert_eq!(closed, Ok(()));
    let (more, _) = adapter.call(ops::Sync {}).await;
    events.extend(more);
    let popup = events
        .iter()
        .find_map(|event| {
            if let Event::PageOpened { opened } = event
                && opened.opener_tab_id.as_ref() == Some(&opener)
            {
                Some(opened.tab.tab_id.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("the popup never opened: {events:?}"));
    assert!(scripted.sent("Target.disposeBrowserContext").is_empty());
    assert_eq!(
        adapter
            .call(ops::GetUrl {
                tab_id: popup.clone()
            })
            .await
            .1,
        Ok("about:blank".to_owned())
    );

    let (_, closed) = adapter.call(ops::CloseTab { tab_id: popup }).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        scripted.sent("Target.disposeBrowserContext"),
        [serde_json::json!({"browserContextId": "C1"})]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn a_tab_opens_while_a_closed_tabs_context_is_still_being_disposed() {
    let scripted = Scripted::new("dispose-stalls");
    let mut adapter = scripted.started().await;
    let closing = open_tab(&mut adapter, "tab-1").await;

    let closed = adapter.send(ops::CloseTab { tab_id: closing }, 10_000);
    adapter.flush().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let opened = adapter.send(
        ops::CreateTab {
            url: None,
            tab_id: Some(TabId::new("tab-2")),
            jar: None,
        },
        1_000,
    );
    let (_, created) = adapter.finish(&opened).await;
    assert_eq!(created.map(|tab| tab.tab_id), Ok(TabId::new("tab-2")));

    let (_, closed) = adapter.finish(&closed).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        scripted.sent("Target.disposeBrowserContext"),
        [serde_json::json!({"browserContextId": "C1"})]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn a_tab_opened_under_a_closing_tabs_id_outlives_that_close() {
    let scripted = Scripted::new("dispose-stalls");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;

    let closed = adapter.send(
        ops::CloseTab {
            tab_id: tab.clone(),
        },
        10_000,
    );
    adapter.flush().await;
    let released = tokio::time::timeout(Duration::from_secs(1), async {
        while adapter
            .call(ops::GetUrl {
                tab_id: tab.clone(),
            })
            .await
            .1
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "the closed tab kept its id while its context was disposed"
    );
    assert_eq!(open_tab(&mut adapter, "tab-1").await, tab);

    let (_, closed) = adapter.finish(&closed).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        adapter
            .call(ops::GetUrl {
                tab_id: tab.clone()
            })
            .await
            .1,
        Ok("about:blank".to_owned())
    );
    let (_, closed) = adapter.call(ops::CloseTab { tab_id: tab }).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        scripted.sent("Target.disposeBrowserContext"),
        [
            serde_json::json!({"browserContextId": "C1"}),
            serde_json::json!({"browserContextId": "C2"})
        ]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn sync_reports_a_request_queued_on_a_frame_session_that_is_still_starting() {
    let scripted = Scripted::new("frame-request");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;

    let (events, synced) = adapter.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    assert!(
        events.contains(&Event::NetworkRequestStarted {
            tab_id: tab,
            request: "T1-frame-request".to_owned(),
        }),
        "{events:?}"
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn a_reload_retried_after_its_deadline_completes_on_its_own_document() {
    let scripted = Scripted::new("late-stale-reload");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;

    let stalled = adapter.send(
        ops::Reload {
            tab_id: tab.clone(),
            wait_until: LoadState::Domcontentloaded,
        },
        300,
    );
    let (_, expired) = adapter.finish(&stalled).await;
    assert!(expired.is_err(), "{expired:?}");

    let (_, retried) = adapter
        .call(ops::Reload {
            tab_id: tab,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(retried.unwrap().title, "Reload 2");
    assert!(adapter.wait_exit().await.success());
}

async fn overlapping_reloads(scenario: &str) -> (Outcome<Tab>, Outcome<Tab>) {
    let scripted = Scripted::new(scenario);
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;
    let first = adapter.send(
        ops::Reload {
            tab_id: tab.clone(),
            wait_until: LoadState::Domcontentloaded,
        },
        3_000,
    );
    let second = adapter.send(
        ops::Reload {
            tab_id: tab,
            wait_until: LoadState::Domcontentloaded,
        },
        3_000,
    );
    adapter.flush().await;
    let (mut first_outcome, mut second_outcome) = (None, None);
    while first_outcome.is_none() || second_outcome.is_none() {
        let FromAdapter::Completed(completion) = adapter.next().await else {
            continue;
        };
        match first.claim(completion) {
            Ok(outcome) => first_outcome = Some(outcome),
            Err(other) => second_outcome = Some(second.claim(other).unwrap()),
        }
    }
    assert!(adapter.wait_exit().await.success());
    (first_outcome.unwrap(), second_outcome.unwrap())
}

#[tokio::test(flavor = "current_thread")]
async fn a_reload_issued_during_another_completes_on_its_own_document() {
    let (first, second) = overlapping_reloads("plain").await;
    assert_eq!(first.unwrap().title, "Reload 1");
    assert_eq!(second.unwrap().title, "Reload 2");
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_reload_leaves_the_reload_after_it_waiting_on_its_own_document() {
    let (first, second) = overlapping_reloads("first-reload-refused").await;
    assert!(first.is_err(), "{first:?}");
    assert_eq!(second.unwrap().title, "Reload 2");
}

#[tokio::test(flavor = "current_thread")]
async fn a_popup_reloaded_as_it_opens_waits_for_its_setup_and_loads() {
    let scripted = Scripted::new("popup-setup-stalls");
    let mut adapter = scripted.started().await;
    let (mut events, created) = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(TabId::new("tab-1")),
            jar: None,
        })
        .await;
    let opener = created.unwrap().tab_id;
    let popup = loop {
        if let Some(popup) = events.iter().find_map(|event| {
            if let Event::PageOpened { opened } = event
                && opened.opener_tab_id.as_ref() == Some(&opener)
            {
                Some(opened.tab.tab_id.clone())
            } else {
                None
            }
        }) {
            break popup;
        }
        let FromAdapter::Event(event) = adapter.next().await else {
            panic!("the adapter answered before the popup opened");
        };
        events.push(event);
    };

    let reload = adapter.send(
        ops::Reload {
            tab_id: popup,
            wait_until: LoadState::Domcontentloaded,
        },
        3_000,
    );
    let (_, reloaded) = adapter.finish(&reload).await;
    assert_eq!(reloaded.unwrap().title, "Reload 1");
    assert!(adapter.wait_exit().await.success());
}

fn outline(entries: &[SnapshotEntry]) -> Vec<(i64, String)> {
    entries
        .iter()
        .map(|entry| match entry {
            SnapshotEntry::Node(node) => (
                node.depth,
                format!("{} {}", node.role, node.name.clone().unwrap_or_default()),
            ),
            SnapshotEntry::Frame(frame) => (
                frame.depth,
                format!("frame {}", frame.url.clone().unwrap_or_default()),
            ),
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn each_frame_is_read_in_its_own_session_and_joined_under_its_owner_and_a_replaced_document_is_stale()
 {
    let scripted = Scripted::new("frames");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "framed").await;

    let (_, captured) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: None,
        })
        .await;
    let entries = captured.unwrap().document.entries.into_entries();
    let joined = vec![
        (0, "document ".to_owned()),
        (1, "heading Scripted top".to_owned()),
        (1, "frame http://same.test/".to_owned()),
        (2, "button Same process".to_owned()),
        (1, "frame http://S1-remote.test/".to_owned()),
        (2, "button Other process".to_owned()),
    ];
    assert_eq!(joined, outline(&entries));

    let calls = scripted.logged("Runtime.callFunctionOn");
    let remote_calls = calls
        .iter()
        .filter(|call| call["sessionId"] == "S1-frame")
        .count();
    assert!(
        remote_calls > 0,
        "the cross-origin frame was not read in its session"
    );
    let owners: Vec<(serde_json::Value, serde_json::Value)> = scripted
        .logged("DOM.getFrameOwner")
        .into_iter()
        .map(|asked| {
            (
                asked["sessionId"].clone(),
                asked["params"]["frameId"].clone(),
            )
        })
        .collect();
    assert!(
        owners.contains(&(serde_json::json!("S1"), serde_json::json!("same"))),
        "{owners:?}"
    );
    assert!(
        owners.contains(&(serde_json::json!("S1"), serde_json::json!("S1-remote"))),
        "{owners:?}"
    );
    assert!(!scripted.sent("Runtime.releaseObjectGroup").is_empty());
    let worlds = scripted.logged("Page.createIsolatedWorld");
    assert_eq!(3, worlds.len(), "one world per frame: {worlds:?}");

    let same = entries
        .iter()
        .find_map(|entry| match entry {
            SnapshotEntry::Node(node) if node.name.as_deref() == Some("Same process") => {
                node.target.clone()
            }
            SnapshotEntry::Node(_) | SnapshotEntry::Frame(_) => None,
        })
        .unwrap();
    let (_, kept) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: Some(same.clone()),
        })
        .await;
    assert_eq!(
        vec![(0, "button Same process".to_owned())],
        outline(&kept.unwrap().document.entries.into_entries())
    );
    assert_eq!(
        3,
        scripted.logged("Page.createIsolatedWorld").len(),
        "a world is kept while its document is shown"
    );

    let (_, reloaded) = adapter
        .call(ops::Reload {
            tab_id: tab.clone(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(reloaded.is_ok(), "{reloaded:?}");
    let (_, stale) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: Some(same),
        })
        .await;
    assert_eq!(
        Err(AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::TargetDetached,
        })),
        stale
    );
    let (_, again) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: None,
        })
        .await;
    assert_eq!(
        joined,
        outline(&again.unwrap().document.entries.into_entries())
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn a_read_abandoned_while_its_frame_owners_are_held_still_lets_them_go() {
    let scripted = Scripted::new("frames-stall");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "framed").await;

    let capture = adapter.send(
        ops::Capture {
            tab_id: tab.clone(),
            target: None,
        },
        1_000,
    );
    let (_, abandoned) = adapter.finish(&capture).await;
    assert_eq!(Err(AdapterError::DeadlineExpired), abandoned.map(|_| ()));
    let stalled = scripted
        .logged("Runtime.callFunctionOn")
        .into_iter()
        .filter(|call| {
            call["params"]["arguments"]
                .as_array()
                .is_some_and(|arguments| {
                    arguments
                        .iter()
                        .any(|argument| argument.get("objectId").is_some())
                })
        })
        .count();
    assert!(stalled > 0, "the read never reached its frame owners");

    let groups = |method: &str| -> std::collections::BTreeSet<String> {
        scripted
            .sent(method)
            .into_iter()
            .filter_map(|params| params["objectGroup"].as_str().map(str::to_owned))
            .collect()
    };
    let held = groups("DOM.resolveNode");
    assert!(held.len() > 1, "{held:?}");
    let released = tokio::time::timeout(Duration::from_secs(5), async {
        while !groups("Runtime.releaseObjectGroup").is_superset(&held) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "the abandoned read kept its frame owners' object group: held {held:?}, released {:?}",
        groups("Runtime.releaseObjectGroup")
    );
    assert!(adapter.wait_exit().await.success());
}
