#![cfg(test)]

mod scripted;
mod support;

use std::path::PathBuf;

use betake_adapter_protocol::types::{
    AdapterError, Bounds, BrowserMode, Capabilities, Capability, Dialog, DialogKind,
    DownloadFailure, DownloadedFile, ErrorCode, HistoryDirection, LaunchConfiguration,
    LaunchFailureCause, LoadState, NavigationFailed, NavigationFailureReason, ObservationFailed,
    ObservationFailure, PlainFailure, Point, ScrollDirection, ShownDocumentState, SnapshotEntry,
    UploadFile, WindowRoom, WindowSize,
};
use betake_adapter_protocol::{
    AnyCall, AnyOutcome, Bytes, ElementTarget, Event, FiniteF64, FromAdapter, HoldId, Json,
    Operation, SendError, TabId, ops,
};
use betake_registry::Engine;
use betake_webkit_adapter::{EMPTY_IDENTITY_DIGEST, PROXY_VARIABLE, pinned_version};
use serde_json::json;

use crate::scripted::{FakeWebKitDir, Scripted};
use crate::support::{
    AdapterProcess, assert_no_browser_running, assert_no_scratch_left, processes,
};

fn pt(x: f64, y: f64) -> Point {
    Point {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Bounds {
    Bounds {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
        width: FiniteF64::new(width).unwrap(),
        height: FiniteF64::new(height).unwrap(),
    }
}

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "PNG too short: {} bytes", bytes.len());
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
    assert_eq!(&bytes[12..16], b"IHDR", "missing IHDR chunk");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width, height)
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
async fn welcome_names_webkit_revision_and_refuses_undeclared_capabilities_before_page() {
    let scripted = Scripted::new("plain");
    let mut adapter = AdapterProcess::spawn(Some(&scripted.fake.root), &[], &[]);

    let FromAdapter::Welcomed(welcome) = adapter.connect().await else {
        panic!("expected welcome");
    };
    assert_eq!(welcome.engine.name, "webkit");
    assert_eq!(welcome.engine.version, pinned_version());
    assert_eq!(
        Some(welcome.capabilities),
        Capabilities::new(Engine::WebKit.capabilities().iter().copied())
    );
    assert!(!welcome.capabilities.contains(Capability::PageData));
    assert!(!welcome.capabilities.contains(Capability::PageActivity));
    assert!(!welcome.capabilities.contains(Capability::FrameStream));
    assert!(!welcome.capabilities.contains(Capability::EncodedStream));
    assert!(!welcome.capabilities.contains(Capability::HandoffInput));
    assert!(!welcome.capabilities.contains(Capability::PageSignals));
    assert_eq!(
        adapter.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None
        })
    );

    let (events, started) = adapter.call(ops::Start {}).await;
    assert_eq!(started, Ok(()));
    assert_eq!(
        events,
        [Event::LaunchConfiguration {
            configuration: Some(LaunchConfiguration {
                browser_mode: BrowserMode::Headless,
                browser_build: format!("playwright-webkit-{}", pinned_version()),
                addons: Vec::new(),
                identity_digest: EMPTY_IDENTITY_DIGEST.to_owned(),
            })
        }]
    );
    let tab = open_tab(&mut adapter, "tab-1").await;
    let before = scripted.all_logged_count();

    assert_eq!(
        adapter.try_send(
            ops::PageData {
                tab_id: tab.clone(),
                quiet_ms: 150,
                hold_ms: 1_000,
                timeout_ms: 1_000,
            },
            30_000
        ),
        Err(SendError::Unsupported(Operation::PageData))
    );
    assert_eq!(
        adapter.try_send(
            ops::ReceivedMedia {
                tab_id: tab.clone(),
                url: "http://127.0.0.1/a.png".to_owned(),
            },
            30_000,
        ),
        Err(SendError::Unsupported(Operation::ReceivedMedia))
    );
    assert_eq!(
        adapter.try_send(
            ops::StreamFramesOpen {
                tab_id: tab.clone()
            },
            30_000
        ),
        Err(SendError::Unsupported(Operation::StreamFramesOpen))
    );
    assert_eq!(
        adapter.try_send(
            ops::FocusedField {
                tab_id: tab.clone()
            },
            30_000
        ),
        Err(SendError::Unsupported(Operation::FocusedField))
    );

    let raw_page_data = adapter
        .call_raw(
            9001,
            AnyCall::PageData(ops::PageData {
                tab_id: tab.clone(),
                quiet_ms: 150,
                hold_ms: 1_000,
                timeout_ms: 1_000,
            }),
        )
        .await;
    assert!(matches!(
        raw_page_data,
        AnyOutcome::PageData(Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::UnsupportedOperation,
            ..
        })))
    ));
    let raw_media = adapter
        .call_raw(
            9002,
            AnyCall::ReceivedMedia(ops::ReceivedMedia {
                tab_id: tab.clone(),
                url: "http://127.0.0.1/a.png".to_owned(),
            }),
        )
        .await;
    assert!(matches!(
        raw_media,
        AnyOutcome::ReceivedMedia(Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::UnsupportedOperation,
            ..
        })))
    ));
    let raw_stream = adapter
        .call_raw(
            9003,
            AnyCall::StreamFramesOpen(ops::StreamFramesOpen {
                tab_id: tab.clone(),
            }),
        )
        .await;
    assert!(matches!(
        raw_stream,
        AnyOutcome::StreamFramesOpen(Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::UnsupportedOperation,
            ..
        })))
    ));
    let raw_focused = adapter
        .call_raw(
            9004,
            AnyCall::FocusedField(ops::FocusedField {
                tab_id: tab.clone(),
            }),
        )
        .await;
    assert!(matches!(
        raw_focused,
        AnyOutcome::FocusedField(Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::UnsupportedOperation,
            ..
        })))
    ));

    assert_eq!(
        scripted.all_logged_count(),
        before,
        "unsupported operations must be refused before reaching WebKit"
    );

    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn refuses_mismatched_protocol_file_and_unset_directory_variable() {
    let drifted = FakeWebKitDir::new("drift", Some("[]"), "exec sleep 1000\n");
    let mut adapter = AdapterProcess::spawn(Some(&drifted.root), &[], &[]);
    let adapter_pid = adapter.pid;
    adapter.connect().await;
    adapter.next().await;

    let (events, started) = adapter.call(ops::Start {}).await;
    assert_eq!(events, []);
    let Err(AdapterError::LaunchFailed(failed)) = started else {
        panic!("expected LaunchFailed, got {started:?}");
    };
    assert_eq!(failed.cause, LaunchFailureCause::BrowserVersionMismatch);
    assert_no_browser_running(adapter_pid).await;
    assert!(adapter.wait_exit().await.success());

    let mut unset = AdapterProcess::spawn(None, &[], &[]);
    unset.connect().await;
    unset.next().await;
    let (_, started) = unset.call(ops::Start {}).await;
    let Err(AdapterError::LaunchFailed(failed)) = started else {
        panic!("expected LaunchFailed, got {started:?}");
    };
    assert_eq!(failed.cause, LaunchFailureCause::FileMissing);
    assert!(failed.detail.contains(betake_webkit::DIRECTORY_VARIABLE));
    assert!(unset.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn proxy_flag_and_environment_variable_configure_both_launch_and_context() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted
        .started_with(&["--proxy", "http://127.0.0.1:3128"], &[])
        .await;
    let _tab = open_tab(&mut adapter, "proxied").await;

    let args = scripted.launch_args();
    assert!(
        args.contains(&"--proxy=http://127.0.0.1:3128".to_owned()),
        "missing --proxy flag in {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg.starts_with("--ignore-host=")),
        "lab proxy must not bypass hosts: {args:?}"
    );
    assert_eq!(
        scripted.sent("Playwright.createContext"),
        [json!({"proxyServer": "http://127.0.0.1:3128"})]
    );
    assert!(adapter.wait_exit().await.success());

    let env_scripted = Scripted::new("plain");
    let mut env_adapter = env_scripted
        .started_with(&[], &[(PROXY_VARIABLE, "127.0.0.1:4128")])
        .await;
    let _tab = open_tab(&mut env_adapter, "env-proxied").await;
    assert!(
        env_scripted
            .launch_args()
            .contains(&"--proxy=http://127.0.0.1:4128".to_owned())
    );
    assert_eq!(
        env_scripted.sent("Playwright.createContext"),
        [json!({"proxyServer": "http://127.0.0.1:4128"})]
    );
    assert!(env_adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn closing_adapter_input_stops_lingering_browser_and_cleans_profile() {
    let scripted = Scripted::new("lingers");
    let adapter = scripted.started().await;
    let adapter_pid = adapter.pid;
    let line = std::fs::read_to_string(scripted.fake.root.join("started")).unwrap();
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

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(adapter_pid).await;
    assert_no_scratch_left(adapter_pid).await;
    assert!(!profile.exists());
}

#[tokio::test(flavor = "current_thread")]
async fn navigation_cross_site_target_swap_history_popup_and_errors_work() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "tab-1").await;

    let (events, first) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://127.0.0.1/first".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let first = first.unwrap();
    assert_eq!(first.url, "http://127.0.0.1/first");
    assert_eq!(first.title, "Title for http://127.0.0.1/first");
    assert!(events.iter().any(|event| matches!(
        event,
        Event::PageLoaded { tab_id, load }
            if tab_id == &tab && load.url == "http://127.0.0.1/first" && load.status == Some(200)
    )));
    let requests: Vec<&String> = events
        .iter()
        .filter_map(|event| {
            if let Event::NetworkRequestStarted { request, .. }
            | Event::NetworkRequestEnded { request, .. } = event
            {
                Some(request)
            } else {
                None
            }
        })
        .collect();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|request| !request.ends_with("-picture")),
        "a picture was reported: {requests:?}"
    );

    let (_, swapped) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://cross-site.test/second".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let swapped = swapped.unwrap();
    assert_eq!(swapped.url, "http://cross-site.test/second");
    assert_eq!(swapped.title, "Swapped Origin");

    let (_, script_title) = adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: "() => document.title".to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(script_title, Ok(Json::String("Swapped Origin".to_owned())));
    let resumes = scripted.sent("Target.resume");
    assert!(
        resumes.contains(&json!({"targetId": "T2"})),
        "provisional target T2 was not resumed: {resumes:?}"
    );

    let (_, back) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab.clone(),
            direction: HistoryDirection::Back,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(back.unwrap().url, "http://127.0.0.1/first");

    let (_, forward) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab.clone(),
            direction: HistoryDirection::Forward,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(forward.unwrap().url, "http://cross-site.test/second");

    let (_, at_end) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab.clone(),
            direction: HistoryDirection::Forward,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(at_end.unwrap().url, "http://cross-site.test/second");

    let (_, refused) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://refused.invalid/".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(
        refused,
        Err(AdapterError::NavigationFailed(NavigationFailed {
            reason: NavigationFailureReason::ConnectionRefused,
        }))
    );

    let (_, json_nav) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://127.0.0.1/data.json".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(json_nav.is_ok());
    let (_, shown) = adapter
        .call(ops::ShownDocument {
            tab_id: tab.clone(),
        })
        .await;
    let shown = shown.unwrap();
    assert_eq!(shown.state, ShownDocumentState::Kept);
    assert_eq!(shown.body.unwrap().content.as_ref(), b"{\"lab\": true}");
    let (_, shown_file) = adapter
        .call(ops::ShownFile {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(shown_file.unwrap().unwrap().media_type, "application/json");

    let (_, cross_json) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://cross-site.test/data.json".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(cross_json.is_ok());
    let (_, cross_shown) = adapter
        .call(ops::ShownDocument {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(cross_shown.unwrap().state, ShownDocumentState::Kept);
    let (_, cross_file) = adapter
        .call(ops::ShownFile {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(cross_file.unwrap().unwrap().media_type, "application/json");

    let (mut popup_events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#popup".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let (more, _) = adapter.call(ops::Sync {}).await;
    popup_events.extend(more);
    let popup = popup_events
        .iter()
        .find_map(|event| {
            if let Event::PageOpened { opened } = event
                && opened.opener_tab_id.as_ref() == Some(&tab)
            {
                Some(opened.tab.tab_id.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("popup missing from {popup_events:?}"));

    assert_eq!(adapter.call(ops::CloseTab { tab_id: tab }).await.1, Ok(()));
    assert!(scripted.sent("Playwright.deleteContext").is_empty());
    assert_eq!(
        adapter.call(ops::CloseTab { tab_id: popup }).await.1,
        Ok(())
    );
    assert_eq!(
        scripted.sent("Playwright.deleteContext"),
        [json!({"browserContextId": "C1"})]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn frames_resolve_owners_via_describe_node_and_replaced_document_is_stale() {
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
    assert_eq!(
        outline(&entries),
        vec![
            (0, "document ".to_owned()),
            (1, "heading WebKit top".to_owned()),
            (1, "frame http://child-frame.test/".to_owned()),
            (2, "button Child button".to_owned()),
        ]
    );
    assert!(!scripted.sent("DOM.describeNode").is_empty());
    assert!(!scripted.sent("Runtime.releaseObjectGroup").is_empty());

    let child_btn = entries
        .iter()
        .find_map(|entry| match entry {
            SnapshotEntry::Node(node) if node.name.as_deref() == Some("Child button") => {
                node.target.clone()
            }
            SnapshotEntry::Node(_) | SnapshotEntry::Frame(_) => None,
        })
        .unwrap();
    let (_, reloaded) = adapter
        .call(ops::Reload {
            tab_id: tab.clone(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(reloaded.is_ok());
    let (_, stale) = adapter
        .call(ops::Capture {
            tab_id: tab,
            target: Some(child_btn),
        })
        .await;
    assert_eq!(
        stale,
        Err(AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::TargetDetached,
        }))
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn look_zoom_scale_and_input_actions_use_webkit_protocol() {
    let scripted = Scripted::new("view-and-input");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "view").await;
    let (_, snap) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: None,
        })
        .await;
    let target = snap
        .unwrap()
        .document
        .entries
        .into_entries()
        .into_iter()
        .find_map(|entry| match entry {
            SnapshotEntry::Node(node) => node.target,
            SnapshotEntry::Frame(_) => None,
        })
        .unwrap();

    let (_, view) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: vec![target.clone()],
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    let view = view.unwrap();
    assert_eq!(view.width, 1280);
    assert_eq!(view.height, 800);
    assert_eq!(view.scroll, pt(12.0, 340.0));
    assert_eq!(png_dimensions(view.png.as_ref()), (1, 1));

    let (_, zoomed) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(rect(20.0, 30.0, 100.0, 80.0)),
            redact_targets: Vec::new(),
        })
        .await;
    assert!(zoomed.is_ok());

    let (_, pixels) = adapter
        .call(ops::CapturePixels {
            tab_id: tab.clone(),
            r#box: rect(5.0, 10.0, 50.0, 40.0),
        })
        .await;
    assert_eq!(png_dimensions(pixels.unwrap().unwrap().as_ref()), (1, 1));

    let shots = scripted.sent("Page.snapshotRect");
    assert_eq!(shots.len(), 3, "{shots:?}");
    assert_eq!(shots[0]["coordinateSystem"], json!("Viewport"));
    assert_eq!(shots[0]["omitDeviceScaleFactor"], json!(true));
    assert_eq!(shots[1]["omitDeviceScaleFactor"], json!(false));
    assert_eq!(shots[2]["omitDeviceScaleFactor"], json!(true));

    let metrics = scripted.sent("Emulation.setDeviceMetricsOverride");
    assert!(
        metrics.iter().any(|m| m["deviceScaleFactor"] == json!(4.0)),
        "zoomed capture should temporarily set deviceScaleFactor: {metrics:?}"
    );
    assert_eq!(
        metrics.last().and_then(|m| m.get("deviceScaleFactor")),
        Some(&json!(1.0)),
        "zoomed capture must restore deviceScaleFactor to 1.0: {metrics:?}"
    );

    let click_ticket = adapter.send(
        ops::Click {
            tab_id: tab.clone(),
            target: target.clone(),
            point: None,
        },
        30_000,
    );
    let click_id = click_ticket.id();
    let (events, clicked) = adapter.finish(&click_ticket).await;
    assert_eq!(clicked, Ok(()));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: click_id
        }]
    );

    let fill_ticket = adapter.send(
        ops::Fill {
            tab_id: tab.clone(),
            text: "Ada".to_owned(),
            target,
        },
        30_000,
    );
    let fill_id = fill_ticket.id();
    let (events, filled) = adapter.finish(&fill_ticket).await;
    assert_eq!(filled, Ok(None));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: fill_id
        }]
    );

    let (_, scrolled) = adapter
        .call(ops::Scroll {
            tab_id: tab.clone(),
            direction: ScrollDirection::Down,
            pixels: 200,
            target: None,
        })
        .await;
    assert!(scrolled.is_ok());

    let mouse = scripted.sent("Input.dispatchMouseEvent");
    assert!(
        mouse
            .iter()
            .any(|ev| ev["type"] == "down" && ev["button"] == "left")
    );
    assert!(
        mouse
            .iter()
            .any(|ev| ev["type"] == "up" && ev["button"] == "left")
    );
    assert!(!scripted.sent("Input.dispatchWheelEvent").is_empty());
    assert!(!scripted.sent("Input.dispatchKeyEvent").is_empty());
    assert_eq!(
        scripted.sent("Page.insertText"),
        vec![json!({"text": "Ada"})]
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn dialogs_uploads_downloads_and_window_sizing_work_over_webkit_protocol() {
    let scripted = Scripted::new("activity");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "act").await;

    let hold = adapter.send(
        ops::HoldDialogs {
            tab_id: tab.clone(),
        },
        30_000,
    );
    assert_eq!(adapter.finish(&hold).await.1, Ok(()));
    let (events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#confirm".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(events.contains(&Event::DialogOpened {
        tab_id: tab.clone(),
        dialog: Dialog {
            kind: DialogKind::Confirm,
            message: "Proceed?".to_owned(),
            default_value: String::new(),
        },
        held: true,
    }));
    assert_eq!(
        adapter
            .call(ops::AnswerDialog {
                tab_id: tab.clone(),
                accept: true,
                text: None,
            })
            .await
            .1,
        Ok(())
    );
    let (_, released) = adapter
        .call(ops::ReleaseDialogs {
            hold: HoldId::from(hold.id()),
        })
        .await;
    assert_eq!(released, Ok(()));
    let (events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#prompt".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, Event::DialogOpened { held: false, .. }))
    );
    assert_eq!(adapter.call(ops::Sync {}).await.1, Ok(()));
    assert_eq!(
        scripted.sent("Dialog.handleJavaScriptDialog"),
        [json!({"accept": true}), json!({"accept": false})]
    );

    let (_, uploaded) = adapter
        .call(ops::Upload {
            tab_id: tab.clone(),
            file: UploadFile {
                name: "notes.txt".to_owned(),
                content: Bytes::from_static(b"hello webkit"),
            },
            target: ElementTarget::new("0:doc-1:1").unwrap(),
        })
        .await;
    assert_eq!(uploaded, Ok(()));
    let grants = scripted.sent("Playwright.grantFileReadAccess");
    assert_eq!(grants.len(), 1);
    let set_files = scripted.sent("DOM.setInputFiles");
    assert_eq!(set_files.len(), 1);
    let uploaded_path = PathBuf::from(set_files[0]["paths"][0].as_str().unwrap());
    assert_eq!(uploaded_path.file_name().unwrap(), "notes.txt");
    assert_eq!(std::fs::read(&uploaded_path).unwrap(), b"hello webkit");

    let (events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#download".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(events.contains(&Event::DownloadStarted {
        tab_id: tab.clone()
    }));
    let (events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#large-download".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(events.contains(&Event::DownloadStarted {
        tab_id: tab.clone()
    }));
    let (_, taken) = adapter
        .call(ops::TakeDownloads {
            tab_id: tab.clone(),
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(
        taken,
        Ok(vec![
            DownloadedFile {
                name: "Q3_report.pdf".to_owned(),
                mime_type: "application/pdf".to_owned(),
                content: Bytes::from_static(b"%PDF-webkit"),
                failure: None,
            },
            DownloadedFile {
                name: "big.bin".to_owned(),
                mime_type: "application/octet-stream".to_owned(),
                content: Bytes::new(),
                failure: Some(DownloadFailure::TooLarge),
            },
        ])
    );

    let (_, room) = adapter
        .call(ops::WindowRoom {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(
        room,
        Ok(Some(WindowRoom {
            normal: WindowSize {
                width: 1280,
                height: 800,
            },
            chrome: WindowSize {
                width: 0,
                height: 0,
            },
            available_height: 800,
        }))
    );
    assert_eq!(
        adapter
            .call(ops::SizeWindow {
                tab_id: tab.clone(),
                size: Some(WindowSize {
                    width: 640,
                    height: 480,
                }),
            })
            .await
            .1,
        Ok(())
    );
    let (_, room_after) = adapter
        .call(ops::WindowRoom {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(
        room_after.unwrap().unwrap().normal,
        WindowSize {
            width: 1280,
            height: 800,
        }
    );
    assert_eq!(
        adapter
            .call(ops::SizeWindow {
                tab_id: tab,
                size: None,
            })
            .await
            .1,
        Ok(())
    );
    let metrics = scripted.sent("Emulation.setDeviceMetricsOverride");
    assert!(
        metrics
            .iter()
            .any(|m| m["width"] == 640 && m["height"] == 480)
    );
    assert_eq!(metrics.last().unwrap()["width"], 1280);
    assert_eq!(metrics.last().unwrap()["height"], 800);

    let pid = adapter.pid;
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
    assert_no_scratch_left(pid).await;
    assert!(!uploaded_path.exists());
}

#[tokio::test(flavor = "current_thread")]
async fn await_download_waits_for_delayed_filename_before_take_downloads() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "dl").await;

    let (_, navigated) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#delayed-download".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(navigated.is_ok());

    let (_, waited) = adapter
        .call(ops::AwaitDownload {
            tab_id: tab.clone(),
            since_ms: 500,
            timeout_ms: 5_000,
        })
        .await;
    assert!(waited.unwrap().started);

    let (_, taken) = adapter
        .call(ops::TakeDownloads {
            tab_id: tab,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(
        taken,
        Ok(vec![DownloadedFile {
            name: "Delayed.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            content: Bytes::from_static(b"%PDF-webkit"),
            failure: None,
        }])
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn zoomed_capture_restores_device_scale_when_deadline_expires() {
    let scripted = Scripted::new("view-and-input");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "zoom-cancel").await;

    let (_, warmed) = adapter
        .call(ops::Capture {
            tab_id: tab.clone(),
            target: None,
        })
        .await;
    assert!(warmed.is_ok());

    let (_, armed) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#stall-snapshot".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(armed.is_ok());

    let ticket = adapter.send(
        ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(rect(20.0, 30.0, 100.0, 80.0)),
            redact_targets: Vec::new(),
        },
        1_000,
    );
    let (_, outcome) = adapter.finish(&ticket).await;
    assert_eq!(outcome, Err(AdapterError::DeadlineExpired));

    let waited = tokio::time::Instant::now();
    loop {
        let metrics = scripted.sent("Emulation.setDeviceMetricsOverride");
        if metrics.iter().any(|m| m["deviceScaleFactor"] == json!(4.0))
            && metrics.last().and_then(|m| m.get("deviceScaleFactor")) == Some(&json!(1.0))
        {
            break;
        }
        assert!(
            waited.elapsed() < std::time::Duration::from_secs(5),
            "deviceScaleFactor was not restored to 1.0 after deadline expiry: {metrics:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn open_dialogs_do_not_stall_sync_or_post_load_and_close_on_cross_site_commit() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "dlg").await;

    let hold = adapter.send(
        ops::HoldDialogs {
            tab_id: tab.clone(),
        },
        30_000,
    );
    assert_eq!(adapter.finish(&hold).await.1, Ok(()));

    let (events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#post-load-dialog".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(
        events.contains(&Event::DialogOpened {
            tab_id: tab.clone(),
            dialog: Dialog {
                kind: DialogKind::Confirm,
                message: "After load?".to_owned(),
                default_value: String::new(),
            },
            held: true,
        }),
        "post-load dialog must surface without stalling the event loop: {events:?}"
    );

    let trees_before = scripted.sent("Page.getResourceTree").len();
    let (_, synced) = adapter.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    assert_eq!(
        scripted.sent("Page.getResourceTree").len(),
        trees_before,
        "round_trip must skip Page.getResourceTree while a dialog is open"
    );

    let (swap_events, swapped) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "http://cross-site.test/after-dialog".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(swapped.is_ok());
    assert!(
        swap_events.contains(&Event::DialogClosed { tab_id: tab }),
        "cross-site commit must emit DialogClosed for the old target's held dialog: {swap_events:?}"
    );

    assert_eq!(
        adapter
            .call(ops::ReleaseDialogs {
                hold: HoldId::from(hold.id()),
            })
            .await
            .1,
        Ok(())
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn popup_enable_pipelines_target_resume_without_deadlocking_paused_web_process() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "opener").await;

    let (mut events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: "about:blank#popup".to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let (more, _) = adapter.call(ops::Sync {}).await;
    events.extend(more);
    let popup = events
        .iter()
        .find_map(|event| {
            if let Event::PageOpened { opened } = event
                && opened.opener_tab_id.as_ref() == Some(&tab)
            {
                Some(opened.tab.tab_id.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("popup missing from {events:?}"));

    let (_, captured) = adapter
        .call(ops::Capture {
            tab_id: popup,
            target: None,
        })
        .await;
    assert!(
        captured.is_ok(),
        "popup must finish setup and answer Capture when inner commands block on Target.resume: {captured:?}"
    );
    let resumes = scripted.sent("Target.resume");
    assert!(
        resumes.len() >= 2,
        "expected Target.resume for both opener and popup: {resumes:?}"
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn back_to_back_downloads_within_since_window_wait_for_second_download() {
    let scripted = Scripted::new("plain");
    let mut adapter = scripted.started().await;
    let tab = open_tab(&mut adapter, "dl-chain").await;

    assert!(
        adapter
            .call(ops::Navigate {
                tab_id: tab.clone(),
                url: "about:blank#download".to_owned(),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .is_ok()
    );
    assert!(
        adapter
            .call(ops::AwaitDownload {
                tab_id: tab.clone(),
                since_ms: 500,
                timeout_ms: 5_000,
            })
            .await
            .1
            .unwrap()
            .started
    );
    let (_, first) = adapter
        .call(ops::TakeDownloads {
            tab_id: tab.clone(),
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(
        first,
        Ok(vec![DownloadedFile {
            name: "Q3_report.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            content: Bytes::from_static(b"%PDF-webkit"),
            failure: None,
        }])
    );

    assert!(
        adapter
            .call(ops::Navigate {
                tab_id: tab.clone(),
                url: "about:blank#delayed-download".to_owned(),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .is_ok()
    );
    assert!(
        adapter
            .call(ops::AwaitDownload {
                tab_id: tab.clone(),
                since_ms: 500,
                timeout_ms: 5_000,
            })
            .await
            .1
            .unwrap()
            .started
    );
    let (_, second) = adapter
        .call(ops::TakeDownloads {
            tab_id: tab,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(
        second,
        Ok(vec![DownloadedFile {
            name: "Delayed.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            content: Bytes::from_static(b"%PDF-webkit"),
            failure: None,
        }])
    );
    assert!(adapter.wait_exit().await.success());
}
