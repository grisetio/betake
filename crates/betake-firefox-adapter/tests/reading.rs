#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AbckState, AdapterError, AttributeInspection, AttributeMissing, Bounds, DiagnosticStage,
    DriverFailure, ElementInspection, ElementInspectionKind, ElementWaitState, EmbeddedDataKind,
    EmbeddedScript, ErrorCode, LookupKind, MediaBody, MediaKind, MetaTag, ModalCover,
    ObservationFailed, ObservationFailure, PageLoad, PlainFailure, RenderedPart, SanitizedCause,
    ShownDocumentState, ShownFile, SkippedData, SkippedResponse, SkippedResponses, SkippedScript,
    SkippedScripts, SkippedSocket, SkippedSockets, SnapshotEntry, TextInspection, ValueInspection,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, Call, Completion, DeadlineMs, ElementTarget, Event, FiniteF64,
    FromAdapter, Json as PageJson, JsonObject, MINORS, Outcome, TabId, Ticket, ops,
};
use serde_json::{Value, json};
use tokio::time::Instant;

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nmedia";
const PNG_B64: &str = "iVBORw0KGgptZWRpYQ==";
const PDF_BYTES: &[u8] = b"%PDF-1.4\n%%EOF\n";
const PDF_B64: &str = "JVBERi0xLjQKJSVFT0YK";

struct Scene {
    directory: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-read-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn command(&self, script: &Value) -> Command {
        let config = self.path("adapter-firefox.json");
        let written = json!({
            "data_dir": self.path("data"),
            "runtime_dir": self.path("runtime"),
            "browser_dir": self.path("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "rapid",
        });
        std::fs::write(&config, written.to_string()).unwrap();
        std::fs::write(self.path("script.json"), script.to_string()).unwrap();
        let mut command = Command::new(ADAPTER);
        command
            .arg("--config")
            .arg(config)
            .arg("--scripted-browser")
            .arg(FAKE_BROWSER)
            .env("BETAKE_FAKE_BROWSER_SCRIPT", self.path("script.json"))
            .env("BETAKE_FAKE_BROWSER_RECORD", self.path("record.jsonl"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    fn record(&self) -> Vec<Value> {
        let Ok(content) = std::fs::read_to_string(self.path("record.jsonl")) else {
            return Vec::new();
        };
        content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.record()
            .iter()
            .filter_map(|line| line.get("received"))
            .filter(|message| message["type"] == "request")
            .map(|message| {
                (
                    message["method"].as_str().unwrap().to_owned(),
                    message["params"].clone(),
                )
            })
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|(method, _)| method)
            .collect()
    }

    fn await_requests(&self, method: &str, count: usize) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let give_up = Instant::now() + Duration::from_secs(10);
        while self
            .methods()
            .iter()
            .filter(|seen| seen.as_str() == method)
            .count()
            < count
        {
            assert!(
                Instant::now() < give_up,
                "the browser never received {count} {method} requests"
            );
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

struct Driven {
    child: Child,
    input: Option<ChildStdin>,
    output: Option<ChildStdout>,
    session: BrokerSession,
    events: Vec<Event>,
    completed: Vec<Completion>,
}

impl Driven {
    fn start(scene: &Scene, script: &Value) -> Self {
        let mut child = scene.command(script).spawn().unwrap();
        let mut driven = Self {
            input: child.stdin.take(),
            output: child.stdout.take(),
            child,
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            events: Vec::new(),
            completed: Vec::new(),
        };
        driven.flush();
        let Some(FromAdapter::Welcomed(_)) = driven.next() else {
            panic!("the adapter sent no welcome");
        };
        assert_eq!(driven.call(ops::Start {}), Ok(()));
        driven.events.clear();
        driven
    }

    fn flush(&mut self) {
        let input = self.input.as_mut().unwrap();
        let mut batch = Vec::new();
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                batch.extend_from_slice(chunk);
            }
        }
        if !batch.is_empty() {
            input.write_all(&batch).unwrap();
        }
        input.flush().unwrap();
        self.session.transmitted();
    }

    fn next(&mut self) -> Option<FromAdapter> {
        loop {
            if let Some(message) = self.session.poll_message().unwrap() {
                return Some(message);
            }
            let output = self.output.as_mut()?;
            let buffer = self.session.buffer_mut();
            let filled = buffer.len();
            buffer.resize(filled + READ_BYTES, 0);
            let read = output.read(&mut buffer[filled..]).unwrap();
            buffer.truncate(filled + read);
            if read == 0 {
                return None;
            }
        }
    }

    fn send<C: Call>(&mut self, call: C) -> Ticket<C> {
        self.send_within(call, 30_000)
    }

    fn send_within<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap();
        self.flush();
        ticket
    }

    fn cancel<C: Call>(&mut self, ticket: &Ticket<C>) {
        self.session.cancel(ticket).unwrap();
        self.flush();
    }

    fn result<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        if let Some(index) = self
            .completed
            .iter()
            .position(|item| item.id() == ticket.id())
        {
            let completion = self.completed.remove(index);
            return ticket
                .claim(completion)
                .unwrap_or_else(|other| panic!("unexpected result {}", other.id()));
        }
        loop {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => match ticket.claim(completion) {
                    Ok(outcome) => return outcome,
                    Err(other) => self.completed.push(other),
                },
                other => panic!("no result for request {}: {other:?}", ticket.id()),
            }
        }
    }

    fn call<C: Call>(&mut self, call: C) -> Outcome<C::Output> {
        let ticket = self.send(call);
        self.result(&ticket)
    }

    fn close(mut self) -> ExitStatus {
        self.input.take();
        while self.next().is_some() {}
        self.child.wait().unwrap()
    }
}

fn tab(id: &str) -> TabId {
    TabId::new(id)
}

fn target(frame: i64, doc: &str, handle: &str) -> ElementTarget {
    ElementTarget::new(format!(r#"[{frame}, "{doc}", "{handle}"]"#)).unwrap()
}

fn finite(value: f64) -> FiniteF64 {
    FiniteF64::new(value).unwrap()
}

fn bounds(x: f64, y: f64, width: f64, height: f64) -> Bounds {
    Bounds {
        x: finite(x),
        y: finite(y),
        width: finite(width),
        height: finite(height),
    }
}

fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.into(),
    })
}

fn open_tab_reply(handle: &str) -> Value {
    json!({"method": "open_tab", "result": {"tab": handle, "url": "about:blank", "title": ""}})
}

fn page_run_reply(value: Value) -> Value {
    json!({"method": "page_run", "result": {"value": value}})
}

fn b64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        let triple = (u32::from(first) << 16) | (u32::from(second) << 8) | u32::from(third);
        out.push(char::from(TABLE[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

#[test]
fn observation_queries_waits_and_scripts_round_trip() {
    let scene = Scene::new("observe");
    let link = target(0, "d1", "a1");
    let button = target(0, "d1", "b1");
    let dialog = target(0, "d1", "dlg1");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            page_run_reply(json!({
                "ready": true,
                "document": "d1",
                "url": "https://a.test/form",
                "entries": [
                    {"depth": 0, "role": "document", "name": "Order"},
                    {"depth": 1, "role": "link", "name": "See plates", "ref": "a1"},
                    {"depth": 1, "role": "button", "name": "Send", "ref": "b1"}
                ]
            })),
            page_run_reply(json!({
                "ready": true,
                "document": "d1",
                "url": "https://a.test/form",
                "entries": [
                    {"depth": 0, "role": "document", "name": "Order"},
                    {"depth": 1, "role": "button", "name": "Send", "ref": "b1", "hit": true}
                ]
            })),
            page_run_reply(json!(true)),
            page_run_reply(json!("https://a.test/plates")),
            page_run_reply(json!(true)),
            {"method": "describe_tab", "result": {"tab": "h1", "url": "https://a.test/form", "title": "Order"}},
            {"method": "describe_tab", "result": {"tab": "h1", "url": "https://a.test/form", "title": "Order"}},
            page_run_reply(json!({"frames": [], "parts": [{"text": "Hello world"}]})),
            page_run_reply(json!({
                "frames": [],
                "parts": [
                    {"text": "Name "},
                    {"control": 0, "value": "Ada", "placeholder": null, "shown": null}
                ]
            })),
            page_run_reply(json!("text")),
            page_run_reply(json!({"frames": [], "parts": [{"text": "Send"}]})),
            page_run_reply(json!({"type": "text", "value": "Ada"})),
            page_run_reply(json!({"type": null, "value": "/plates"})),
            page_run_reply(json!({"type": null, "value": null})),
            page_run_reply(json!({"dialogs": [{"inert": 2, "escapable": true}], "inert": 2})),
            page_run_reply(json!(true)),
            page_run_reply(json!([true, false])),
            page_run_reply(json!([0, null])),
            page_run_reply(json!(["One Northern delta"])),
            page_run_reply(json!([[0, 120], [[10, 20, 80, 30, 0, 0, 0, 0, 1]], [800, 600]])),
            page_run_reply(json!(true)),
            {"method": "document_shown", "result": {
                "url": "https://a.test/plates.pdf",
                "held": {"body": PDF_B64, "type": "application/pdf", "name": "plates.pdf"}
            }},
            {"method": "document_described", "result": {
                "url": "https://a.test/plates.pdf",
                "type": "application/pdf",
                "name": "plates.pdf",
                "size": 15
            }},
            page_run_reply(json!({"echo": 42})),
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    let created = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();
    assert_eq!(created.tab_id, tab("tab-1"));

    let snapshot = adapter
        .call(ops::Capture {
            tab_id: tab("tab-1"),
            target: None,
        })
        .unwrap();
    assert_eq!(snapshot.url, "https://a.test/form");
    let entries = snapshot.document.entries.entries();
    assert_eq!(entries.len(), 3);
    assert!(matches!(
        &entries[1],
        SnapshotEntry::Node(node) if node.role == "link" && node.target == Some(link.clone())
    ));

    let found = adapter
        .call(ops::Find {
            tab_id: tab("tab-1"),
            kind: LookupKind::Role,
            query: "button".into(),
            name: Some("Send".into()),
            limit: Some(5),
        })
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].target, Some(button.clone()));

    assert_eq!(
        adapter.call(ops::ResolveUrl {
            tab_id: tab("tab-1"),
            target: link.clone(),
        }),
        Ok(Some("https://a.test/plates".into()))
    );
    assert_eq!(
        adapter.call(ops::WaitForElement {
            tab_id: tab("tab-1"),
            target: button.clone(),
            state: ElementWaitState::Visible,
            timeout_ms: 500,
        }),
        Ok(())
    );
    assert_eq!(
        adapter.call(ops::WaitForUrl {
            tab_id: tab("tab-1"),
            url_glob: "*/form".into(),
            timeout_ms: 500,
        }),
        Ok(())
    );
    assert_eq!(
        adapter.call(ops::WaitForText {
            tab_id: tab("tab-1"),
            text: "Hello world".into(),
            timeout_ms: 500,
        }),
        Ok(())
    );

    let rendered = adapter
        .call(ops::ReadRenderedText {
            tab_id: tab("tab-1"),
            target: None,
            controls: vec![button.clone()],
            media: vec![],
        })
        .unwrap();
    assert_eq!(rendered.parts.len(), 2);
    assert!(matches!(
        &rendered.parts[1],
        RenderedPart::Control(control) if control.target == button && control.value.as_deref() == Some("Ada")
    ));

    assert!(matches!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: button.clone(),
            kind: ElementInspectionKind::Text,
            attribute_name: None,
        }),
        Ok(ElementInspection::Text(TextInspection { input_type: Some(ref kind), .. })) if kind == "text"
    ));
    assert_eq!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: button.clone(),
            kind: ElementInspectionKind::Value,
            attribute_name: None,
        }),
        Ok(ElementInspection::Value(ValueInspection {
            input_type: Some("text".into()),
            value: "Ada".into(),
        }))
    );
    assert_eq!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: link.clone(),
            kind: ElementInspectionKind::Attribute,
            attribute_name: Some("href".into()),
        }),
        Ok(ElementInspection::Attribute(AttributeInspection {
            input_type: None,
            value: "/plates".into(),
        }))
    );
    assert_eq!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: link.clone(),
            kind: ElementInspectionKind::Attribute,
            attribute_name: Some("data-missing".into()),
        }),
        Ok(ElementInspection::AttributeMissing(AttributeMissing {
            input_type: None,
        }))
    );

    let inertness = adapter
        .call(ops::Inertness {
            tab_id: tab("tab-1"),
            dialogs: vec![dialog.clone()],
        })
        .unwrap();
    assert_eq!(inertness.inert_controls, 2);
    assert_eq!(
        inertness.dialogs,
        vec![Some(ModalCover {
            inert_controls: 2,
            escapable: true,
        })]
    );
    assert_eq!(
        adapter.call(ops::ConsentHandlerBusy {
            tab_id: tab("tab-1"),
        }),
        Ok(true)
    );
    assert_eq!(
        adapter.call(ops::BehindDialog {
            tab_id: tab("tab-1"),
            dialog: dialog.clone(),
            targets: vec![link.clone(), button.clone()],
        }),
        Ok(vec![true, false])
    );
    assert_eq!(
        adapter.call(ops::SameElements {
            tab_id: tab("tab-1"),
            known: vec![button.clone()],
            found: vec![button.clone(), link.clone()],
        }),
        Ok(vec![Some(0), None])
    );
    assert_eq!(
        adapter.call(ops::RowTexts {
            tab_id: tab("tab-1"),
            targets: vec![button.clone()],
        }),
        Ok(vec![Some("One Northern delta".into())])
    );

    let geometry = adapter
        .call(ops::Geometry {
            tab_id: tab("tab-1"),
            targets: vec![button.clone()],
            shown: true,
        })
        .unwrap();
    assert_eq!(geometry.scroll.y, finite(120.0));
    assert_eq!(geometry.placements.len(), 1);
    assert!(geometry.placements[0].is_some());

    assert_eq!(
        adapter.call(ops::FinishAnimations {
            tab_id: tab("tab-1"),
            around: button.clone(),
            margin_px: 20,
            timeout_ms: 500,
        }),
        Ok(true)
    );

    let shown_doc = adapter
        .call(ops::ShownDocument {
            tab_id: tab("tab-1"),
        })
        .unwrap();
    assert_eq!(shown_doc.state, ShownDocumentState::Kept);
    assert_eq!(shown_doc.file_name, "plates.pdf");
    assert_eq!(
        shown_doc.body,
        Some(MediaBody {
            content: Bytes::from_static(PDF_BYTES),
            declared_type: Some("application/pdf".into()),
        })
    );

    assert_eq!(
        adapter.call(ops::ShownFile {
            tab_id: tab("tab-1"),
        }),
        Ok(Some(ShownFile {
            url: "https://a.test/plates.pdf".into(),
            media_type: "application/pdf".into(),
            file_name: "plates.pdf".into(),
            size: Some(15),
        }))
    );

    let mut arg = JsonObject::new();
    arg.insert("x", PageJson::Int(42));
    let mut expected = JsonObject::new();
    expected.insert("echo", PageJson::Int(42));
    assert_eq!(
        adapter.call(ops::RunPageScript {
            tab_id: tab("tab-1"),
            script: "(arg) => ({ echo: arg.x })".into(),
            argument: PageJson::Object(arg),
        }),
        Ok(PageJson::Object(expected))
    );

    assert!(adapter.close().success());
}

#[test]
fn view_capture_reveals_target_with_wheel_scroll_and_frames_binary_attachments() {
    let scene = Scene::new("view");
    let button = target(0, "d1", "b1");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            page_run_reply(json!(null)),
            page_run_reply(json!([800, 600])),
            {"method": "input_read", "params": {"name": "revealRoute"},
             "result": {"value": {"token": "sc1", "wheel": {"point": [400, 300], "still": false, "same": true}, "horizontal": false, "sign": 1, "distance": 120}}},
            {"method": "input_read", "params": {"name": "viewport"},
             "result": {"value": {"clientWidth": 800, "clientHeight": 600, "scrollX": 0, "scrollY": 0, "screenX": 0, "screenY": 0}}},
            {"method": "input_run", "result": {}},
            {"method": "input_read", "params": {"name": "scrollerState"},
             "result": {"value": [0, 1000, 600]}},
            {"method": "input_run", "result": {}},
            {"method": "input_read", "params": {"name": "scrollerState"},
             "result": {"value": [120, 1000, 600]}, "repeat": true},
            {"method": "input_read", "params": {"name": "forgetScroller"}, "result": {"value": null}},
            {"method": "input_read", "params": {"name": "revealRoute"}, "result": {"value": null}},
            page_run_reply(json!([10, 20, 120, 40])),
            page_run_reply(json!([])),
            page_run_reply(json!({"found": [], "described": {"details": [], "absorbed": []}})),
            page_run_reply(json!(2)),
            {"method": "page_image", "result": {"png": PNG_B64}},
            page_run_reply(json!([800, 600])),
            {"method": "page_image", "result": {"png": PNG_B64}},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();

    let view = adapter
        .call(ops::CaptureView {
            tab_id: tab("tab-1"),
            target: Some(button),
            marks: vec![],
            media: vec![],
            region: None,
            redact_targets: Vec::new(),
        })
        .unwrap();
    assert_eq!(view.png, Bytes::from_static(PNG_BYTES));
    assert_eq!((view.width, view.height), (120, 40));

    let pixels = adapter
        .call(ops::CapturePixels {
            tab_id: tab("tab-1"),
            r#box: bounds(0.0, 0.0, 50.0, 40.0),
        })
        .unwrap();
    assert_eq!(pixels, Some(Bytes::from_static(PNG_BYTES)));

    let methods = scene.methods();
    assert!(methods.iter().any(|method| method == "input_run"));
    assert!(
        scene
            .requests()
            .iter()
            .any(|(method, params)| method == "input_read" && params["name"] == "forgetScroller")
    );
    assert!(adapter.close().success());
}

#[test]
fn page_data_media_and_signals_cover_redaction_slots_and_cancel_cleanup() {
    let scene = Scene::new("data-media-signals");
    let canvas = target(0, "d1", "c1");
    let deep_json = format!("{}1{}", "[".repeat(5_000), "]".repeat(5_000));
    let mut bad_events = Vec::new();
    for index in 1..=8 {
        let req = format!("bad-{index}");
        bad_events.push(json!({
            "event": {
                "name": "data_response",
                "tab": "h1",
                "request": req,
                "url": format!("https://a.test/bad/{index}"),
                "declared": "application/json",
                "length": null,
                "body": true,
                "navigation": false
            }
        }));
        let body = match index {
            1..=3 => Value::Null,
            4..=5 => json!("not-valid-base64!!!"),
            6..=7 => json!(b64url(b"not json")),
            _ => json!(b64url(deep_json.as_bytes())),
        };
        bad_events.push(json!({
            "event": {
                "name": "data_body",
                "tab": "h1",
                "request": req,
                "body": body
            }
        }));
    }
    bad_events.push(json!({
        "event": {
            "name": "data_response",
            "tab": "h1",
            "request": "good-9",
            "url": "https://a.test/api?token=secret&q=ok",
            "declared": "application/json; charset=utf-8",
            "length": null,
            "body": true,
            "navigation": false
        }
    }));
    bad_events.push(json!({
        "event": {
            "name": "data_body",
            "tab": "h1",
            "request": "good-9",
            "body": b64url(br#"{"item":"plate","access_token":"xyz"}"#)
        }
    }));

    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "navigate",
             "send": bad_events,
             "result": {"tab": "h1", "url": "https://a.test/page", "title": "Data"}},
            page_run_reply(json!({
                "scripts": [["json-ld", "", "{\"@type\":\"Article\"}"]],
                "meta": [["description", "Survey"]],
                "skipped": {"count": 7, "latest": [["state", "__STATE__", 3_000_000], ["odd"]]}
            })),
            {"method": "data_sockets", "result": {"count": 3, "sockets": [
                {"url": "wss://a.test/feed?token=secret", "messages": 2, "size": 20},
                {"url": 7, "messages": 2, "size": 20},
                {"url": "wss://a.test/live", "messages": 1, "size": 9},
                {"url": "wss://a.test/feed?token=renewed", "messages": 4, "size": 40}
            ]}},
            page_run_reply(json!({"kind": "svg", "markup": "<svg/>"})),
            {"method": "media_received", "result": {"body": PNG_B64, "type": "image/png"}},
            {"method": "media_expect", "result": {}},
            page_run_reply(json!(true)),
            {"method": "media_arrived", "result": {"status": 200, "body": PNG_B64, "type": "image/png"}},
            {"method": "describe_tab", "result": {"tab": "h1", "url": "https://a.test/page", "title": "Data"}},
            {"method": "describe_tab", "result": {"tab": "h1", "url": "https://a.test/page", "title": "Data"}},
            page_run_reply(json!(["Data", ["Body text", 9, 2, 1, "text/html"]])),
            {"method": "page_frames", "result": [{"frame": 0, "parent": null, "url": "https://a.test/page"}]},
            {"method": "page_cookies", "result": {"names": ["cf_clearance", "other"], "abck": "valid"}},
            page_run_reply(json!([1280, 720])),
            page_run_reply(json!([])),
            {"method": "describe_tab", "result": {"tab": "h1", "url": "https://a.test/page", "title": "Data"}},
            page_run_reply(json!(["Data", ["Body text", 9, 2, 1, "text/html"]])),
            {"method": "page_frames", "result": [{"frame": 0, "parent": null, "url": "https://a.test/page"}]},
            {"method": "page_cookies", "result": {"names": ["_abck"], "abck": "invalid"}},
            page_run_reply(json!([1280, 720])),
            page_run_reply(json!([])),
            {"method": "media_expect", "result": {}},
            {"method": "page_run", "silent": true},
            {"method": "media_unexpect", "result": {}},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();
    adapter
        .call(ops::Navigate {
            tab_id: tab("tab-1"),
            url: "https://a.test/page".into(),
            wait_until: betake_adapter_protocol::types::LoadState::Domcontentloaded,
        })
        .unwrap();

    let data = adapter
        .call(ops::PageData {
            tab_id: tab("tab-1"),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .unwrap();
    assert_eq!(data.loading, 0);
    assert_eq!(data.responses.len(), 1);
    assert_eq!(
        data.responses[0].url,
        "https://a.test/api?token=[redacted]&q=ok"
    );
    assert_eq!(
        data.responses[0].content,
        Bytes::from_static(br#"{"item":"plate","access_token":"[redacted]"}"#)
    );
    assert_eq!(
        data.embedded,
        vec![EmbeddedScript {
            kind: EmbeddedDataKind::JsonLd,
            name: String::new(),
            text: r#"{"@type":"Article"}"#.into(),
        }]
    );
    assert_eq!(
        data.meta,
        vec![MetaTag {
            name: "description".into(),
            content: "Survey".into(),
        }]
    );
    assert_eq!(
        data.skipped,
        SkippedData {
            scripts: SkippedScripts {
                count: 7,
                latest: vec![SkippedScript {
                    kind: EmbeddedDataKind::State,
                    name: "__STATE__".into(),
                    size: 3_000_000,
                }],
            },
            sockets: SkippedSockets {
                count: 3,
                latest: vec![
                    SkippedSocket {
                        url: "wss://a.test/live".into(),
                        messages: 1,
                        size: 9,
                    },
                    SkippedSocket {
                        url: "wss://a.test/feed?token=[redacted]".into(),
                        messages: 6,
                        size: 60,
                    },
                ],
            },
            ..SkippedData::default()
        }
    );

    let media = adapter
        .call(ops::FindMedia {
            tab_id: tab("tab-1"),
            target: canvas,
        })
        .unwrap();
    assert_eq!(media.kind, MediaKind::Svg);
    assert_eq!(
        media.body,
        Some(MediaBody {
            content: Bytes::from_static(b"<svg/>"),
            declared_type: Some("image/svg+xml".into()),
        })
    );

    assert_eq!(
        adapter.call(ops::ReceivedMedia {
            tab_id: tab("tab-1"),
            url: "https://a.test/a.png".into(),
        }),
        Ok(Some(MediaBody {
            content: Bytes::from_static(PNG_BYTES),
            declared_type: Some("image/png".into()),
        }))
    );

    assert_eq!(
        adapter.call(ops::RequestMedia {
            tab_id: tab("tab-1"),
            url: "https://a.test/b.png".into(),
        }),
        Ok(MediaBody {
            content: Bytes::from_static(PNG_BYTES),
            declared_type: Some("image/png".into()),
        })
    );

    let signals = adapter
        .call(ops::ReadPageSignals {
            tab_id: tab("tab-1"),
            load: PageLoad {
                url: "https://a.test/page".into(),
                status: Some(200),
            },
        })
        .unwrap();
    assert_eq!(signals.status, Some(200));
    assert_eq!(signals.cookie_names, vec!["cf_clearance".to_owned()]);
    assert_eq!(signals.abck_state, AbckState::Valid);

    let current = adapter
        .call(ops::ReadCurrentPageSignals {
            tab_id: tab("tab-1"),
        })
        .unwrap();
    assert_eq!(current.status, None);
    assert_eq!(current.cookie_names, vec!["_abck".to_owned()]);
    assert_eq!(current.abck_state, AbckState::Invalid);

    let cancelled = adapter.send(ops::RequestMedia {
        tab_id: tab("tab-1"),
        url: "https://a.test/cancel.png".into(),
    });
    scene.await_requests("media_expect", 2);
    scene.await_requests("page_run", 6);
    adapter.cancel(&cancelled);
    assert_eq!(adapter.result(&cancelled), Err(AdapterError::Cancelled));
    scene.await_requests("media_unexpect", 1);

    assert!(adapter.close().success());
}

#[test]
fn stale_detached_browser_page_pdf_surrogate_deep_json_and_deadline_match_contract() {
    let scene = Scene::new("edges");
    let stale_target = target(0, "d1", "stale");
    let gone_target = target(2, "d2", "gone");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "page_run", "result": {"stale": true}},
            {"method": "page_run", "result": {"gone": true}},
            {"method": "page_run", "result": {"gone": true}},
            {"method": "page_run", "result": {"unavailable": true}},
            {"method": "page_run", "result": {"unavailable": true}},
            {"method": "page_run", "result": {"viewer": true}},
            {"method": "page_run", "result": {"viewer": true}},
            {"method": "viewer_text", "result": {"loading": false, "whole": true, "text": "Atlas of estuary channels"}},
            {"method": "page_run", "result": {"viewer": true}},
            {"method": "viewer_view", "result": {"viewport": [800, 600], "scroll": [0, 0], "scale": 1.0}},
            {"method": "page_image", "result": {"png": PNG_B64}},
            {"method": "page_run", "raw_response": r#"{"type":"response","id":$id,"result":{"value":{"frames":[],"parts":[{"text":"a\ud800b"}]}}}"#},
            {"method": "page_run", "deep_result": 5000},
            page_run_reply(json!("still-alive")),
            {"method": "page_run", "silent": true},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();

    assert_eq!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: stale_target,
            kind: ElementInspectionKind::Value,
            attribute_name: None,
        }),
        Err(failed(ErrorCode::StaleRef, "element is detached"))
    );

    assert_eq!(
        adapter.call(ops::InspectElement {
            tab_id: tab("tab-1"),
            target: gone_target,
            kind: ElementInspectionKind::Value,
            attribute_name: None,
        }),
        Err(failed(ErrorCode::StaleRef, "element is detached"))
    );

    assert_eq!(
        adapter.call(ops::Capture {
            tab_id: tab("tab-1"),
            target: None,
        }),
        Err(AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::BrowserPage,
        }))
    );

    assert_eq!(
        adapter.call(ops::RunPageScript {
            tab_id: tab("tab-1"),
            script: "() => 1".into(),
            argument: PageJson::Null,
        }),
        Err(failed(
            ErrorCode::BrowserPage,
            "this is a browser page, such as New Tab, that betake cannot read or drive",
        ))
    );

    assert_eq!(
        adapter.call(ops::Capture {
            tab_id: tab("tab-1"),
            target: None,
        }),
        Err(AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::FileViewer,
        }))
    );

    let pdf_text = adapter
        .call(ops::ReadRenderedText {
            tab_id: tab("tab-1"),
            target: None,
            controls: vec![],
            media: vec![],
        })
        .unwrap();
    assert!(matches!(
        pdf_text.parts.as_slice(),
        [RenderedPart::Text(chunk)] if chunk.text == "Atlas of estuary channels"
    ));

    let pdf_view = adapter
        .call(ops::CaptureView {
            tab_id: tab("tab-1"),
            target: None,
            marks: vec![],
            media: vec![],
            region: None,
            redact_targets: Vec::new(),
        })
        .unwrap();
    assert_eq!(pdf_view.png, Bytes::from_static(PNG_BYTES));
    assert_eq!((pdf_view.width, pdf_view.height), (800, 600));

    let surrogate_text = adapter
        .call(ops::ReadRenderedText {
            tab_id: tab("tab-1"),
            target: None,
            controls: vec![],
            media: vec![],
        })
        .unwrap();
    assert!(matches!(
        surrogate_text.parts.as_slice(),
        [RenderedPart::Text(chunk)] if chunk.text == "a\u{fffd}b"
    ));

    assert_eq!(
        adapter.call(ops::RunPageScript {
            tab_id: tab("tab-1"),
            script: "() => deep()".into(),
            argument: PageJson::Null,
        }),
        Err(failed(
            ErrorCode::OutputTooLarge,
            "the result exceeds the adapter frame or message limit",
        ))
    );

    assert_eq!(
        adapter.call(ops::RunPageScript {
            tab_id: tab("tab-1"),
            script: "() => 'still-alive'".into(),
            argument: PageJson::Null,
        }),
        Ok(PageJson::String("still-alive".into()))
    );

    let expired = adapter.send_within(
        ops::WaitForText {
            tab_id: tab("tab-1"),
            text: "never".into(),
            timeout_ms: 5_000,
        },
        150,
    );
    assert_eq!(adapter.result(&expired), Err(AdapterError::DeadlineExpired));

    assert!(adapter.close().success());
}

#[test]
fn stranded_reveal_returns_driver_failure_wire_shape() {
    let scene = Scene::new("stranded");
    let button = target(0, "d1", "fixed-outside");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            page_run_reply(json!(null)),
            page_run_reply(json!([800, 600])),
            {"method": "input_read", "params": {"name": "revealRoute"}, "result": {"value": {"stranded": true}}},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();

    assert_eq!(
        adapter.call(ops::CaptureView {
            tab_id: tab("tab-1"),
            target: Some(button),
            marks: vec![],
            media: vec![],
            region: None,
            redact_targets: Vec::new(),
        }),
        Err(AdapterError::DriverFailure(DriverFailure {
            stage: DiagnosticStage::TargetValidation,
            cause: SanitizedCause::InvalidTarget,
            code: ErrorCode::InvalidTarget,
            detail: "the ref is fixed outside the viewport, so no scroll can bring it into view"
                .into(),
        }))
    );

    assert!(adapter.close().success());
}

#[test]
fn request_media_unexpect_runs_at_deadline_and_timeout_reports_unloaded_media() {
    let scene = Scene::new("media-timeout");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "media_expect", "result": {}},
            {"method": "page_run", "error": {"class": "timeout"}},
            {"method": "media_unexpect", "result": {}},
            {"method": "media_expect", "result": {}},
            {"method": "page_run", "silent": true},
            {"method": "media_unexpect", "result": {}},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();

    assert_eq!(
        adapter.call(ops::RequestMedia {
            tab_id: tab("tab-1"),
            url: "https://a.test/timeout.png".into(),
        }),
        Err(failed(
            ErrorCode::NotFound,
            "the browser could not load the media",
        ))
    );
    scene.await_requests("media_unexpect", 1);

    let expired = adapter.send_within(
        ops::RequestMedia {
            tab_id: tab("tab-1"),
            url: "https://a.test/deadline.png".into(),
        },
        150,
    );
    let outcome = adapter.result(&expired);
    assert!(
        matches!(
            outcome,
            Err(AdapterError::DeadlineExpired)
                | Err(AdapterError::Failed(PlainFailure {
                    code: ErrorCode::NotFound,
                    ..
                }))
        ),
        "unexpected outcome: {outcome:?}"
    );
    scene.await_requests("media_unexpect", 2);
    let recorded = scene.requests();
    let unexpect_urls: Vec<&str> = recorded
        .iter()
        .filter(|(method, _)| method == "media_unexpect")
        .filter_map(|(_, params)| params.get("url").and_then(Value::as_str))
        .collect();
    assert_eq!(
        unexpect_urls,
        vec!["https://a.test/timeout.png", "https://a.test/deadline.png"]
    );

    assert!(adapter.close().success());
}

#[test]
fn reading_operation_fails_with_not_found_when_tab_rebinds_or_channel_restarts() {
    let scene = Scene::new("rebind");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            page_run_reply(json!({"frames": [], "parts": [{"text": "Not yet"}]})),
            {"method": "close_tab", "result": {}},
            open_tab_reply("h2"),
            page_run_reply(json!({"frames": [], "parts": [{"text": "Not yet"}]})),
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();

    let waiting = adapter.send(ops::WaitForText {
        tab_id: tab("tab-1"),
        text: "Ready".into(),
        timeout_ms: 5_000,
    });
    scene.await_requests("page_run", 1);
    adapter
        .call(ops::CloseTab {
            tab_id: tab("tab-1"),
        })
        .unwrap();
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();
    assert_eq!(
        adapter.result(&waiting),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        scene
            .methods()
            .iter()
            .filter(|method| method.as_str() == "page_run")
            .count(),
        1
    );

    let waiting_restart = adapter.send(ops::WaitForText {
        tab_id: tab("tab-1"),
        text: "Ready".into(),
        timeout_ms: 5_000,
    });
    scene.await_requests("page_run", 2);
    adapter.call(ops::Stop {}).unwrap();
    assert_eq!(
        adapter.result(&waiting_restart),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );

    assert!(adapter.close().success());
}

#[test]
fn page_data_skips_ninth_response_while_eight_reading_slots_are_held() {
    let scene = Scene::new("reading-cap");
    let mut events = Vec::new();
    for slot in 0..8 {
        events.push(json!({
            "event": {
                "name": "data_response",
                "tab": "h1",
                "request": format!("hold-{slot}"),
                "url": format!("https://a.test/slot/{slot}"),
                "declared": "application/json",
                "length": null,
                "body": true,
                "navigation": false
            }
        }));
    }
    events.push(json!({
        "event": {
            "name": "data_response",
            "tab": "h1",
            "request": "overflow-9",
            "url": "https://a.test/slot/overflow",
            "declared": "application/json",
            "length": null,
            "body": true,
            "navigation": false
        }
    }));
    events.push(json!({
        "event": {
            "name": "data_body",
            "tab": "h1",
            "request": "overflow-9",
            "body": b64url(br#"{"skipped":true}"#)
        }
    }));
    for slot in 0..8 {
        let body = format!(r#"{{"slot":{slot}}}"#);
        events.push(json!({
            "event": {
                "name": "data_body",
                "tab": "h1",
                "request": format!("hold-{slot}"),
                "body": b64url(body.as_bytes())
            }
        }));
    }

    let after_events = vec![
        json!({
            "event": {
                "name": "data_response",
                "tab": "h1",
                "request": "after-10",
                "url": "https://a.test/slot/after",
                "declared": "application/json",
                "length": null,
                "body": true,
                "navigation": false
            }
        }),
        json!({
            "event": {
                "name": "data_body",
                "tab": "h1",
                "request": "after-10",
                "body": b64url(br#"{"kept":true}"#)
            }
        }),
    ];

    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "navigate",
             "send": events,
             "result": {"tab": "h1", "url": "https://a.test/cap", "title": "Cap"}},
            page_run_reply(json!({"scripts": [], "meta": []})),
            {"method": "data_sockets", "result": {"count": 0, "sockets": []}},
            {"method": "describe_tab",
             "send": after_events,
             "result": {"tab": "h1", "url": "https://a.test/cap", "title": "Cap"}},
            page_run_reply(json!({"scripts": [], "meta": []})),
            {"method": "data_sockets", "result": {"count": 0, "sockets": []}},
        ]
    });
    let mut adapter = Driven::start(&scene, &script);
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab("tab-1")),
            jar: None,
        })
        .unwrap();
    adapter
        .call(ops::Navigate {
            tab_id: tab("tab-1"),
            url: "https://a.test/cap".into(),
            wait_until: betake_adapter_protocol::types::LoadState::Domcontentloaded,
        })
        .unwrap();

    let first = adapter
        .call(ops::PageData {
            tab_id: tab("tab-1"),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .unwrap();
    let urls: Vec<&str> = first
        .responses
        .iter()
        .map(|item| item.url.as_str())
        .collect();
    assert_eq!(urls.len(), 8);
    assert!(!urls.contains(&"https://a.test/slot/overflow"));
    let busy = SkippedData {
        busy: SkippedResponses {
            count: 1,
            latest: vec![SkippedResponse {
                url: "https://a.test/slot/overflow".into(),
                size: None,
            }],
        },
        ..SkippedData::default()
    };
    assert_eq!(first.skipped, busy);

    adapter
        .call(ops::GetUrl {
            tab_id: tab("tab-1"),
        })
        .unwrap();
    let second = adapter
        .call(ops::PageData {
            tab_id: tab("tab-1"),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .unwrap();
    let second_urls: Vec<&str> = second
        .responses
        .iter()
        .map(|item| item.url.as_str())
        .collect();
    assert_eq!(second_urls.len(), 9);
    assert!(second_urls.contains(&"https://a.test/slot/after"));
    assert!(!second_urls.contains(&"https://a.test/slot/overflow"));
    assert_eq!(second.skipped, busy);

    assert!(adapter.close().success());
}
