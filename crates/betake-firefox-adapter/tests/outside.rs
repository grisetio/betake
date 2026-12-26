#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, Dialog, DialogKind, DownloadFailure, DownloadWait,
    DownloadedFile, DriverFailure, ErrorCode, PlainFailure, SanitizedCause, UploadFile,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, Call, DeadlineMs, ElementTarget, Event, FromAdapter, HoldId, MINORS,
    Outcome, TabId, Ticket, ops,
};
use serde_json::{Value, json};
use tokio::time::Instant;

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;
const NO_FILE_CHOOSER: &str = "the element is no file input and opened no file chooser";

struct Scene {
    directory: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-outside-{name}-{}-{id}", std::process::id()));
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
            "profile_dir": self.path("profile"),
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

    fn result<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        loop {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => {
                    return ticket
                        .claim(completion)
                        .unwrap_or_else(|other| panic!("unexpected result {}", other.id()));
                }
                other => panic!("no result for request {}: {other:?}", ticket.id()),
            }
        }
    }

    fn either<A: Call, B: Call>(
        &mut self,
        first: &Ticket<A>,
        second: &Ticket<B>,
    ) -> (Outcome<A::Output>, Outcome<B::Output>) {
        let mut outcomes = (None, None);
        while outcomes.0.is_none() || outcomes.1.is_none() {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => match first.claim(completion) {
                    Ok(outcome) => outcomes.0 = Some(outcome),
                    Err(completion) => outcomes.1 = Some(second.claim(completion).unwrap()),
                },
                other => panic!("no result: {other:?}"),
            }
        }
        (outcomes.0.unwrap(), outcomes.1.unwrap())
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

fn token() -> ElementTarget {
    ElementTarget::new("[0, \"doc-1\", \"el-1\"]").unwrap()
}

fn invalid(detail: &str) -> AdapterError {
    AdapterError::DriverFailure(DriverFailure {
        stage: DiagnosticStage::TargetValidation,
        cause: SanitizedCause::InvalidTarget,
        code: ErrorCode::InvalidTarget,
        detail: detail.to_owned(),
    })
}

fn not_found(detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code: ErrorCode::NotFound,
        detail: detail.to_owned(),
    })
}

fn event(fields: Value) -> Value {
    let mut fields = fields;
    fields["tab"] = json!("h1");
    json!({ "event": fields })
}

fn ping(sends: Vec<Value>) -> Value {
    json!({"method": "ping", "send": sends, "result": {}})
}

fn dialog_opened(handle: &str, kind: &str, message: &str, default: &str) -> Value {
    event(
        json!({"name": "dialog_opened", "dialog": handle, "kind": kind,
                 "message": message, "default": default}),
    )
}

fn download_started(handle: &str, filename: &str, declared: &str) -> Value {
    event(json!({"name": "download_started", "download": handle,
                 "filename": filename, "declared": declared}))
}

fn download_finished(handle: &str, path: Option<&str>, failure: Option<&str>) -> Value {
    event(json!({"name": "download_finished", "download": handle,
                 "path": path, "failure": failure}))
}

fn read(name: &str, value: Value) -> Value {
    json!({"method": "input_read", "params": {"name": name}, "repeat": true, "result": {"value": value}})
}

fn viewport() -> Value {
    json!({"clientWidth": 800, "clientHeight": 600, "scrollX": 0, "scrollY": 0, "screenX": 0, "screenY": 0})
}

fn script(first: Vec<Value>) -> Value {
    let mut replies = vec![
        json!({"method": "open_tab", "result": {"tab": "h1", "url": "about:blank", "title": ""}}),
    ];
    replies.extend(first);
    replies.extend([
        read("viewport", viewport()),
        read(
            "actionable",
            json!({"ready": true, "box": [100.0, 100.0, 50.0, 20.0], "view": viewport()}),
        ),
        read("choice", json!({"checkable": false, "hidden": null})),
        read("inputAllowed", json!(true)),
        json!({"method": "input_read", "repeat": true, "result": {"value": null}}),
        json!({"method": "input_covered", "repeat": true, "result": null}),
        json!({"method": "input_pointer", "repeat": true, "result": [10.0, 20.0]}),
        json!({"method": "input_activate", "repeat": true, "result": {}}),
        json!({"method": "input_run", "repeat": true, "result": {}}),
        json!({"method": "input_close_choosers_on_press", "repeat": true, "result": {}}),
        json!({"method": "input_keep_choosers", "repeat": true, "result": {}}),
        json!({"method": "upload_disarm", "repeat": true, "result": {}}),
        json!({"method": "dialog_answer", "repeat": true, "result": {}}),
        json!({"method": "download_discard", "repeat": true, "result": {}}),
        json!({"method": "ping", "repeat": true, "result": {}}),
    ]);
    json!({ "replies": replies })
}

fn opened(adapter: &mut Driven) {
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap();
    adapter.events.clear();
}

fn sent(scene: &Scene, method: &str) -> Vec<Value> {
    scene
        .requests()
        .into_iter()
        .filter(|(seen, _)| seen == method)
        .map(|(_, mut params)| {
            if let Value::Object(fields) = &mut params {
                fields.remove("timeoutMs");
            }
            params
        })
        .collect()
}

fn shown(kind: DialogKind, message: &str, default: &str) -> Dialog {
    Dialog {
        kind,
        message: message.to_owned(),
        default_value: default.to_owned(),
    }
}

fn hold(adapter: &mut Driven) -> HoldId {
    let ticket = adapter.send(ops::HoldDialogs {
        tab_id: tab("tab-1"),
    });
    assert_eq!(adapter.result(&ticket), Ok(()));
    HoldId::from(ticket.id())
}

fn downloads_folder(scene: &Scene) -> PathBuf {
    let folder = scene.path("profile").join("betake-downloads");
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn file(
    name: &str,
    mime_type: &str,
    content: &[u8],
    failure: Option<DownloadFailure>,
) -> DownloadedFile {
    DownloadedFile {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        content: Bytes::copy_from_slice(content),
        failure,
    }
}

#[test]
fn an_unheld_dialog_is_dismissed_at_once_and_reported() {
    let scene = Scene::new("unheld");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![ping(vec![
            dialog_opened("d1", "alert", "Hello", ""),
            dialog_opened("d2", "confirm", "Sure?", "ignored"),
        ])]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Alert, "Hello", ""),
                held: false,
            },
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Confirm, "Sure?", ""),
                held: false,
            },
        ]
    );
    scene.await_requests("dialog_answer", 2);
    assert_eq!(
        sent(&scene, "dialog_answer"),
        [
            json!({"dialog": "d1", "accept": false}),
            json!({"dialog": "d2", "accept": false}),
        ]
    );
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Err(not_found("no dialog is open"))
    );
    assert!(adapter.close().success());
}

#[test]
fn a_held_confirm_waits_for_its_answer_either_way() {
    let scene = Scene::new("confirm");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![
                dialog_opened("d1", "confirm", "Keep?", ""),
                dialog_opened("d2", "confirm", "Second?", ""),
                dialog_opened("d3", "alert", "Note", ""),
            ]),
            ping(vec![dialog_opened("d4", "confirm", "Again?", "")]),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Confirm, "Keep?", ""),
                held: true,
            },
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Confirm, "Second?", ""),
                held: false,
            },
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Alert, "Note", ""),
                held: false,
            },
        ]
    );
    adapter.events.clear();
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Ok(())
    );
    assert_eq!(
        adapter.events,
        [Event::DialogClosed {
            tab_id: tab("tab-1")
        }]
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: false,
            text: None,
        }),
        Ok(())
    );
    assert_eq!(
        sent(&scene, "dialog_answer"),
        [
            json!({"dialog": "d2", "accept": false}),
            json!({"dialog": "d3", "accept": false}),
            json!({"dialog": "d1", "accept": true}),
            json!({"dialog": "d4", "accept": false}),
        ]
    );
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-2"),
            accept: true,
            text: None,
        }),
        Err(not_found("tab was not found"))
    );
    assert!(adapter.close().success());
}

#[test]
fn a_held_prompt_takes_text_or_its_default_and_nothing_else_does() {
    let scene = Scene::new("prompt");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![dialog_opened("p1", "prompt", "Name?", "anon")]),
            ping(vec![dialog_opened("p2", "prompt", "Name?", "anon")]),
            ping(vec![dialog_opened("p3", "prompt", "Name?", "anon")]),
            ping(vec![dialog_opened("c1", "confirm", "Sure?", "")]),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    let answers = [(true, Some("Ada")), (true, None), (false, Some("unsent"))];
    for (accept, text) in answers {
        assert_eq!(adapter.call(ops::Sync {}), Ok(()));
        assert_eq!(
            adapter.call(ops::AnswerDialog {
                tab_id: tab("tab-1"),
                accept,
                text: text.map(str::to_owned),
            }),
            Ok(())
        );
    }
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: Some("x".into()),
        }),
        Err(invalid("only a prompt dialog takes text"))
    );
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Ok(())
    );
    assert_eq!(
        sent(&scene, "dialog_answer"),
        [
            json!({"dialog": "p1", "accept": true, "text": "Ada"}),
            json!({"dialog": "p2", "accept": true, "text": "anon"}),
            json!({"dialog": "p3", "accept": false}),
            json!({"dialog": "c1", "accept": true}),
        ]
    );
    assert_eq!(
        adapter.events[0],
        Event::DialogOpened {
            tab_id: tab("tab-1"),
            dialog: shown(DialogKind::Prompt, "Name?", "anon"),
            held: true,
        }
    );
    assert!(adapter.close().success());
}

#[test]
fn holds_nest_and_a_release_leaves_the_open_dialog_answerable() {
    let scene = Scene::new("release");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![dialog_opened("d1", "confirm", "One?", "")]),
            ping(vec![event(
                json!({"name": "dialog_closed", "dialog": "other"}),
            )]),
            ping(vec![dialog_opened("d2", "confirm", "Two?", "")]),
            ping(vec![event(
                json!({"name": "dialog_closed", "dialog": "d2"}),
            )]),
            ping(vec![dialog_opened("d3", "confirm", "Three?", "")]),
        ]),
    );
    opened(&mut adapter);
    let outer = hold(&mut adapter);
    let inner = hold(&mut adapter);
    assert_eq!(adapter.call(ops::ReleaseDialogs { hold: inner }), Ok(()));
    assert_eq!(adapter.call(ops::ReleaseDialogs { hold: inner }), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::ReleaseDialogs { hold: outer }), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Ok(())
    );
    hold(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Err(not_found("no dialog is open"))
    );
    assert_eq!(
        adapter.call(ops::ReleaseDialogs {
            hold: HoldId(9_999)
        }),
        Ok(())
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let held = |message: &str, held: bool| Event::DialogOpened {
        tab_id: tab("tab-1"),
        dialog: shown(DialogKind::Confirm, message, ""),
        held,
    };
    let closed = Event::DialogClosed {
        tab_id: tab("tab-1"),
    };
    assert_eq!(
        adapter.events,
        [
            held("One?", true),
            closed.clone(),
            held("Two?", true),
            closed,
            held("Three?", true),
        ]
    );
    assert_eq!(
        sent(&scene, "dialog_answer"),
        [json!({"dialog": "d1", "accept": true})]
    );
    assert!(adapter.close().success());
}

#[test]
fn settle_returns_when_a_held_dialog_opens_or_is_open() {
    let scene = Scene::new("settle");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            json!({"method": "page_run", "silent": true, "repeat": true}),
            ping(vec![dialog_opened("d1", "confirm", "Leave?", "")]),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    let settling = adapter.send(ops::Settle {
        tab_id: tab("tab-1"),
        include_frames: false,
        quiet_ms: 40,
        timeout_ms: 5_000,
    });
    scene.await_requests("page_run", 1);
    let syncing = adapter.send(ops::Sync {});
    assert_eq!(adapter.either(&settling, &syncing), (Ok(()), Ok(())));
    let runs = sent(&scene, "page_run").len();
    assert_eq!(
        adapter.call(ops::Settle {
            tab_id: tab("tab-1"),
            include_frames: false,
            quiet_ms: 40,
            timeout_ms: 5_000,
        }),
        Ok(())
    );
    assert_eq!(sent(&scene, "page_run").len(), runs);
    assert!(adapter.close().success());
}

#[test]
fn a_finished_download_is_read_from_the_download_folder_and_discarded() {
    let scene = Scene::new("download");
    let folder = downloads_folder(&scene);
    std::fs::write(folder.join("report.pdf"), b"%PDF-1.7").unwrap();
    std::fs::write(scene.path("secret.txt"), b"secret").unwrap();
    std::os::unix::fs::symlink(scene.path("secret.txt"), folder.join("linked.txt")).unwrap();
    let inside = folder.join("report.pdf").display().to_string();
    let outside = scene.path("secret.txt").display().to_string();
    let linked = folder.join("linked.txt").display().to_string();
    let mut adapter = Driven::start(
        &scene,
        &script(vec![ping(vec![
            download_started("a", "../Report Q1.pdf", "application/pdf; charset=binary"),
            download_started("b", "big.zip", ""),
            download_started("c", "secret.txt", "text/plain"),
            download_started("d", "linked.txt", ""),
            download_started("e", "broken", ""),
            download_finished("a", Some(&inside), None),
            download_finished("b", None, Some("too_large")),
            download_finished("c", Some(&outside), None),
            download_finished("d", Some(&linked), None),
            download_finished("e", None, Some("interrupted")),
        ])]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        vec![
            Event::DownloadStarted {
                tab_id: tab("tab-1")
            };
            5
        ]
    );
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 1_000,
        }),
        Ok(vec![
            file("Report_Q1.pdf", "application/pdf", b"%PDF-1.7", None),
            file(
                "big.zip",
                "application/zip",
                b"",
                Some(DownloadFailure::TooLarge)
            ),
            file(
                "secret.txt",
                "text/plain",
                b"",
                Some(DownloadFailure::Failed)
            ),
            file(
                "linked.txt",
                "text/plain",
                b"",
                Some(DownloadFailure::Failed)
            ),
        ])
    );
    assert_eq!(
        sent(&scene, "download_discard"),
        ["a", "b", "c", "d"].map(|handle| json!({"download": handle}))
    );
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 1_000,
        }),
        Ok(vec![file(
            "broken",
            "application/octet-stream",
            b"",
            Some(DownloadFailure::Failed)
        ),])
    );
    assert_eq!(
        sent(&scene, "download_discard"),
        ["a", "b", "c", "d", "e"].map(|handle| json!({"download": handle}))
    );
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 1_000,
        }),
        Ok(Vec::new())
    );
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-9"),
            timeout_ms: 1_000,
        }),
        Ok(Vec::new())
    );
    assert!(adapter.close().success());
}

#[test]
fn a_download_still_running_at_the_timeout_is_handed_over_unfinished() {
    let scene = Scene::new("unfinished");
    let folder = downloads_folder(&scene);
    std::fs::write(folder.join("late.txt"), b"late").unwrap();
    let late = folder.join("late.txt").display().to_string();
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![download_started("a", "slow.bin", "")]),
            ping(vec![download_started("b", "late.txt", "")]),
            ping(vec![download_finished("b", Some(&late), None)]),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let begun = Instant::now();
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 150,
        }),
        Ok(vec![file(
            "slow.bin",
            "application/octet-stream",
            b"",
            Some(DownloadFailure::Unfinished)
        )])
    );
    assert!(begun.elapsed() >= Duration::from_millis(150));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let taking = adapter.send(ops::TakeDownloads {
        tab_id: tab("tab-1"),
        timeout_ms: 10_000,
    });
    let syncing = adapter.send(ops::Sync {});
    let (taken, synced) = adapter.either(&taking, &syncing);
    assert_eq!(synced, Ok(()));
    assert_eq!(
        taken,
        Ok(vec![file("late.txt", "text/plain", b"late", None)])
    );
    assert_eq!(
        sent(&scene, "download_discard"),
        [json!({"download": "a"}), json!({"download": "b"})]
    );
    assert!(adapter.close().success());
}

#[test]
fn a_download_the_browser_takes_with_it_is_handed_over_failed_at_once() {
    let scene = Scene::new("lost");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![download_started("a", "stuck.csv", "text/csv")]),
            json!({"method": "ping", "silent": true, "exit": 1}),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let begun = Instant::now();
    let taking = adapter.send(ops::TakeDownloads {
        tab_id: tab("tab-1"),
        timeout_ms: 60_000,
    });
    let syncing = adapter.send(ops::Sync {});
    let (taken, _) = adapter.either(&taking, &syncing);
    assert_eq!(
        taken,
        Ok(vec![file(
            "stuck.csv",
            "text/csv",
            b"",
            Some(DownloadFailure::Failed)
        )])
    );
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert!(sent(&scene, "download_discard").is_empty());
    let _ = adapter.close();
}

#[test]
fn taking_downloads_honours_cancel_and_deadline_and_still_discards() {
    let scene = Scene::new("take-cancel");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![ping(vec![
            download_started("a", "a.bin", ""),
            download_started("b", "b.bin", ""),
        ])]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let taking = adapter.send(ops::TakeDownloads {
        tab_id: tab("tab-1"),
        timeout_ms: 10_000,
    });
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.session.cancel(&taking).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&taking), Err(AdapterError::Cancelled));
    scene.await_requests("download_discard", 2);
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 10_000,
        }),
        Ok(Vec::new())
    );
    assert!(adapter.close().success());

    let scene = Scene::new("take-deadline");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![ping(vec![download_started("a", "a.bin", "")])]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let expiring = adapter.send_within(
        ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 10_000,
        },
        100,
    );
    assert_eq!(
        adapter.result(&expiring),
        Err(AdapterError::DeadlineExpired)
    );
    scene.await_requests("download_discard", 1);
    assert!(adapter.close().success());
}

#[test]
fn awaiting_a_download_asks_the_browser_only_when_none_has_started() {
    let scene = Scene::new("await");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            json!({"method": "download_await", "result": {"loading": "http://127.0.0.1/file"}}),
            json!({"method": "download_await",
                   "send": [download_started("a", "a.bin", "")], "result": {}}),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(
        adapter.call(ops::AwaitDownload {
            tab_id: tab("tab-1"),
            since_ms: -5,
            timeout_ms: 250,
        }),
        Ok(DownloadWait {
            started: false,
            loading: Some("http://127.0.0.1/file".into()),
        })
    );
    assert_eq!(
        adapter.call(ops::AwaitDownload {
            tab_id: tab("tab-1"),
            since_ms: 1_000,
            timeout_ms: -1,
        }),
        Ok(DownloadWait {
            started: true,
            loading: None,
        })
    );
    assert_eq!(
        adapter.call(ops::AwaitDownload {
            tab_id: tab("tab-1"),
            since_ms: 0,
            timeout_ms: 250,
        }),
        Ok(DownloadWait {
            started: true,
            loading: None,
        })
    );
    assert_eq!(
        sent(&scene, "download_await"),
        [
            json!({"tab": "h1", "sinceMs": 0, "waitMs": 250}),
            json!({"tab": "h1", "sinceMs": 1000, "waitMs": 0}),
        ]
    );
    assert_eq!(
        adapter.call(ops::AwaitDownload {
            tab_id: tab("tab-9"),
            since_ms: 0,
            timeout_ms: 250,
        }),
        Err(not_found("tab was not found"))
    );
    assert!(adapter.close().success());
}

fn upload_file() -> UploadFile {
    UploadFile {
        name: "notes.txt".into(),
        content: Bytes::from_static(b"hi"),
    }
}

#[test]
fn an_oversized_upload_never_arms_the_chooser() {
    let scene = Scene::new("upload-limit");
    let mut adapter = Driven::start(&scene, &script(Vec::new()));
    opened(&mut adapter);
    assert_eq!(
        adapter.call(ops::Upload {
            tab_id: tab("tab-1"),
            target: token(),
            file: UploadFile {
                name: "large.bin".to_owned(),
                content: Bytes::from(vec![7; betake_protocol::MAX_FILE_BYTES + 1]),
            },
        }),
        Err(invalid("FILE must not exceed 45 MiB"))
    );
    assert!(sent(&scene, "upload_arm").is_empty());
    assert!(adapter.close().success());
}

#[test]
fn an_upload_answers_its_chooser_and_never_reports_it() {
    let scene = Scene::new("upload");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            json!({"method": "upload_arm", "result": {"window": 7}}),
            json!({"method": "upload_answered",
                   "send": [event(json!({"name": "file_chooser_opened"}))],
                   "result": "waiting"}),
            json!({"method": "upload_answered", "result": "taken"}),
            json!({"method": "upload_answered", "result": "answered"}),
        ]),
    );
    opened(&mut adapter);
    let ticket = adapter.send(ops::Upload {
        tab_id: tab("tab-1"),
        file: upload_file(),
        target: token(),
    });
    assert_eq!(adapter.result(&ticket), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [Event::InputVisible {
            request_id: ticket.id()
        }]
    );
    assert_eq!(
        sent(&scene, "upload_arm"),
        [json!({"tab": "h1", "frame": 0, "name": "notes.txt", "content": "aGk="})]
    );
    assert_eq!(
        sent(&scene, "upload_answered"),
        vec![json!({"tab": "h1", "frame": 0, "window": 7}); 3]
    );
    let order: Vec<String> = scene
        .methods()
        .into_iter()
        .filter(|method| {
            method.starts_with("upload") || method.contains("choosers") || method == "input_run"
        })
        .collect();
    assert_eq!(
        order,
        [
            "upload_arm",
            "input_close_choosers_on_press",
            "input_run",
            "upload_answered",
            "upload_answered",
            "upload_answered",
            "input_keep_choosers",
            "upload_disarm",
        ]
    );
    assert!(adapter.close().success());
}

#[test]
fn a_chooser_no_upload_answered_is_reported() {
    let scene = Scene::new("chooser");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![event(json!({"name": "file_chooser_opened"}))]),
            json!({"method": "upload_arm", "result": {"window": 7}}),
            json!({"method": "upload_answered",
                   "send": [event(json!({"name": "file_chooser_opened"}))],
                   "result": "unarmed"}),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let chooser = Event::FileChooserOpened {
        tab_id: tab("tab-1"),
    };
    assert_eq!(adapter.events, std::slice::from_ref(&chooser));
    adapter.events.clear();
    let ticket = adapter.send(ops::Upload {
        tab_id: tab("tab-1"),
        file: upload_file(),
        target: token(),
    });
    assert_eq!(adapter.result(&ticket), Err(invalid(NO_FILE_CHOOSER)));
    assert_eq!(
        adapter.events,
        [
            Event::InputVisible {
                request_id: ticket.id()
            },
            chooser,
        ]
    );
    assert_eq!(sent(&scene, "upload_disarm").len(), 1);
    assert_eq!(sent(&scene, "input_keep_choosers").len(), 1);
    assert_eq!(
        adapter.call(ops::Upload {
            tab_id: tab("tab-1"),
            file: upload_file(),
            target: ElementTarget::new("not a target").unwrap(),
        }),
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::StaleRef,
            detail: "element is detached".into(),
        }))
    );
    assert!(adapter.close().success());
}

#[test]
fn a_cancelled_or_expired_upload_still_disarms() {
    let scene = Scene::new("upload-cancel");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            json!({"method": "upload_arm", "repeat": true, "result": {"window": 7}}),
            json!({"method": "upload_answered", "repeat": true, "result": "taken"}),
        ]),
    );
    opened(&mut adapter);
    let cancelled = adapter.send(ops::Upload {
        tab_id: tab("tab-1"),
        file: upload_file(),
        target: token(),
    });
    scene.await_requests("upload_answered", 2);
    assert!(adapter.session.cancel(&cancelled).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&cancelled), Err(AdapterError::Cancelled));
    scene.await_requests("upload_disarm", 1);
    let begun = Instant::now();
    let expiring = adapter.send_within(
        ops::Upload {
            tab_id: tab("tab-1"),
            file: upload_file(),
            target: token(),
        },
        8_000,
    );
    assert_eq!(
        adapter.result(&expiring),
        Err(AdapterError::DeadlineExpired)
    );
    assert!(begun.elapsed() >= Duration::from_secs(5));
    assert!(begun.elapsed() < Duration::from_secs(8));
    scene.await_requests("upload_disarm", 2);
    assert_eq!(sent(&scene, "input_keep_choosers").len(), 2);
    assert!(adapter.close().success());
}

#[test]
fn events_for_a_closed_tab_are_ignored_and_a_lost_browser_fails_the_answer() {
    let scene = Scene::new("closed");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![dialog_opened("d1", "confirm", "Sure?", "")]),
            json!({"method": "dialog_answer", "silent": true, "exit": 0}),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    adapter.events.clear();
    let answered = adapter.call(ops::AnswerDialog {
        tab_id: tab("tab-1"),
        accept: true,
        text: None,
    });
    assert_eq!(
        adapter.events.first(),
        Some(&Event::DialogClosed {
            tab_id: tab("tab-1")
        })
    );
    assert!(
        matches!(
            &answered,
            Err(AdapterError::DriverFailure(DriverFailure {
                code: ErrorCode::BrowserCrashed,
                ..
            }))
        ),
        "{answered:?}"
    );
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Err(not_found("no dialog is open"))
    );
    assert!(adapter.close().success());

    let scene = Scene::new("gone");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![event(json!({"name": "tab_closed"}))]),
            ping(vec![
                dialog_opened("d1", "alert", "Late", ""),
                download_started("a", "a.bin", ""),
                event(json!({"name": "file_chooser_opened"})),
            ]),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [Event::PageClosed {
            tab_id: tab("tab-1")
        }]
    );
    assert!(sent(&scene, "dialog_answer").is_empty());
    assert!(adapter.close().success());
}

fn dialog_events(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::DialogOpened { .. } | Event::DialogClosed { .. } | Event::PageClosed { .. }
            )
        })
        .cloned()
        .collect()
}

fn navigating_with_dialogs(outcome: Value) -> Value {
    let mut reply = json!({"method": "navigate", "send": [
        dialog_opened("d1", "alert", "Hi", ""),
        dialog_opened("d2", "confirm", "Sure?", ""),
    ]});
    for (name, value) in outcome.as_object().unwrap() {
        reply[name] = value.clone();
    }
    reply
}

fn creating(url: &str) -> ops::CreateTab {
    ops::CreateTab {
        url: Some(url.to_owned()),
        tab_id: Some(tab("tab-1")),
        jar: None,
    }
}

#[test]
fn dialogs_of_a_tab_being_created_wait_for_it_and_vanish_with_a_failed_one() {
    let scene = Scene::new("creating-failed");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![navigating_with_dialogs(json!({"error": {
            "class": "navigation_failed", "status": "NS_ERROR_CONNECTION_REFUSED"}}))]),
    );
    hold(&mut adapter);
    assert!(adapter.call(creating("http://127.0.0.1/refused")).is_err());
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(dialog_events(&adapter.events), []);
    scene.await_requests("dialog_answer", 1);
    assert_eq!(
        sent(&scene, "dialog_answer"),
        [json!({"dialog": "d1", "accept": false})]
    );
    assert!(adapter.close().success());

    let scene = Scene::new("creating");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![navigating_with_dialogs(
            json!({"result": {"url": "http://127.0.0.1/page", "title": "page"}}),
        )]),
    );
    hold(&mut adapter);
    assert!(adapter.call(creating("http://127.0.0.1/page")).is_ok());
    assert_eq!(
        dialog_events(&adapter.events),
        [
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Alert, "Hi", ""),
                held: false,
            },
            Event::DialogOpened {
                tab_id: tab("tab-1"),
                dialog: shown(DialogKind::Confirm, "Sure?", ""),
                held: true,
            },
        ]
    );
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Ok(())
    );
    assert!(adapter.close().success());
}

#[test]
fn a_tab_that_closes_or_is_forgotten_closes_its_held_dialog_first() {
    let opened_and_closed = [
        Event::DialogOpened {
            tab_id: tab("tab-1"),
            dialog: shown(DialogKind::Confirm, "Sure?", ""),
            held: true,
        },
        Event::DialogClosed {
            tab_id: tab("tab-1"),
        },
    ];
    let scene = Scene::new("closing");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![dialog_opened("d1", "confirm", "Sure?", "")]),
            ping(vec![event(json!({"name": "tab_closed"}))]),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let mut expected = opened_and_closed.to_vec();
    expected.push(Event::PageClosed {
        tab_id: tab("tab-1"),
    });
    assert_eq!(dialog_events(&adapter.events), expected);
    assert!(adapter.close().success());

    let scene = Scene::new("forgotten");
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![dialog_opened("d1", "confirm", "Sure?", "")]),
            json!({"method": "describe_tab", "error": {"class": "no_tab"}}),
        ]),
    );
    opened(&mut adapter);
    hold(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(
        adapter
            .call(ops::GetUrl {
                tab_id: tab("tab-1")
            })
            .is_err()
    );
    assert_eq!(dialog_events(&adapter.events), opened_and_closed);
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab("tab-1"),
            accept: true,
            text: None,
        }),
        Err(not_found("tab was not found"))
    );
    assert!(adapter.close().success());
}

#[test]
fn a_ninth_pending_download_is_discarded_unannounced() {
    let scene = Scene::new("ninth");
    let handles = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let mut adapter = Driven::start(
        &scene,
        &script(vec![ping(
            handles
                .iter()
                .map(|handle| download_started(handle, "file.bin", ""))
                .collect(),
        )]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        vec![
            Event::DownloadStarted {
                tab_id: tab("tab-1")
            };
            8
        ]
    );
    scene.await_requests("download_discard", 1);
    assert_eq!(sent(&scene, "download_discard"), [json!({"download": "i"})]);
    assert!(adapter.close().success());
}

#[test]
fn a_discard_cut_off_by_the_deadline_keeps_the_file_already_read() {
    let scene = Scene::new("discard-deadline");
    let folder = downloads_folder(&scene);
    std::fs::write(folder.join("kept.txt"), b"kept").unwrap();
    let kept = folder.join("kept.txt").display().to_string();
    let mut adapter = Driven::start(
        &scene,
        &script(vec![
            ping(vec![
                download_started("a", "kept.txt", ""),
                download_finished("a", Some(&kept), None),
            ]),
            json!({"method": "download_discard", "silent": true}),
        ]),
    );
    opened(&mut adapter);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let taking = adapter.send_within(
        ops::TakeDownloads {
            tab_id: tab("tab-1"),
            timeout_ms: 1_000,
        },
        400,
    );
    assert_eq!(
        adapter.result(&taking),
        Ok(vec![file("kept.txt", "text/plain", b"kept", None)])
    );
    assert_eq!(sent(&scene, "download_discard"), [json!({"download": "a"})]);
    assert!(adapter.close().success());
}
