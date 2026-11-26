#![cfg(test)]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Capabilities, DiagnosticStage, DriverFailure, ErrorCode, LaunchFailed,
    LaunchFailureCause, LoadState, NavigationFailed, NavigationFailureReason, PageOpened,
    PlainFailure, SanitizedCause, Tab, UploadFile,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, Call, DeadlineMs, ElementTarget, Event, FromAdapter, MAJOR,
    MAX_FRAME_BYTES, MINORS, Outcome, TabId, Ticket, ops,
};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;

struct Scene {
    directory: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn command(&self, script: Option<&Value>) -> Command {
        let config = self.path("adapter-firefox.json");
        let written = json!({
            "data_dir": self.path("data"),
            "runtime_dir": self.path("runtime"),
            "browser_dir": self.path("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "esr",
        });
        std::fs::write(&config, written.to_string()).unwrap();
        let mut command = Command::new(ADAPTER);
        command
            .arg("--config")
            .arg(config)
            .env("BETAKE_DATA_DIR", self.path("data"))
            .env("BETAKE_SOCKET_PATH", self.path("no-broker.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(script) = script {
            std::fs::write(self.path("script.json"), script.to_string()).unwrap();
            command
                .arg("--scripted-browser")
                .arg(FAKE_BROWSER)
                .env("BETAKE_FAKE_BROWSER_SCRIPT", self.path("script.json"))
                .env("BETAKE_FAKE_BROWSER_RECORD", self.path("record.jsonl"));
        }
        command
    }

    fn methods(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|(method, _)| method)
            .collect()
    }

    fn await_request(&self, method: &str) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let give_up = Instant::now() + Duration::from_secs(10);
        while !self.methods().iter().any(|seen| seen == method) {
            assert!(
                Instant::now() < give_up,
                "the browser never received {method}"
            );
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        }
    }

    fn record(&self) -> Vec<Value> {
        std::fs::read_to_string(self.path("record.jsonl"))
            .unwrap()
            .lines()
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

    fn browser_is_gone(&self) -> bool {
        let record = self.record();
        let mut browsers = record.iter().filter_map(|line| line.get("connected"));
        browsers.all(|browser| {
            let pid = i32::try_from(browser["pid"].as_u64().unwrap()).unwrap();
            let pid = Pid::from_raw(pid).unwrap();
            matches!(test_kill_process(pid), Err(Errno::SRCH))
        })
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
    fn start(scene: &Scene, script: Option<&Value>) -> Self {
        Self::spawn(&mut scene.command(script))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command.spawn().unwrap();
        let mut driven = Self {
            input: child.stdin.take(),
            output: child.stdout.take(),
            child,
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            events: Vec::new(),
        };
        driven.flush();
        let Some(FromAdapter::Welcomed(welcome)) = driven.next() else {
            panic!("the adapter sent no welcome");
        };
        assert_eq!(welcome.engine.name, "firefox-patched");
        assert_eq!(welcome.capabilities, Capabilities::all());
        assert_eq!(welcome.capabilities.iter().count(), 17);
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

    fn timed<C: Call>(&mut self, call: C, deadline_ms: i64) -> (Outcome<C::Output>, Duration) {
        let sent = Instant::now();
        let ticket = self.send_within(call, deadline_ms);
        let outcome = self.result(&ticket);
        (outcome, sent.elapsed())
    }

    fn result<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        loop {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => {
                    return ticket
                        .claim(completion)
                        .unwrap_or_else(|other| panic!("a result for request {}", other.id()));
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

    fn rest(mut self) -> (ExitStatus, Vec<FromAdapter>) {
        let mut rest = Vec::new();
        while let Some(message) = self.next() {
            rest.push(message);
        }
        (self.child.wait().unwrap(), rest)
    }

    fn close(mut self) -> (ExitStatus, Vec<FromAdapter>) {
        self.input.take();
        self.rest()
    }
}

fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.into(),
    })
}

fn tab(id: &str) -> TabId {
    TabId::new(id)
}

fn open_tab_reply(handle: &str) -> Value {
    json!({"method": "open_tab", "result": {"tab": handle, "url": "about:blank", "title": ""}})
}

#[test]
fn without_a_browser_the_shell_answers_the_handshake_sync_and_every_operation() {
    let scene = Scene::new("no-browser");
    let mut adapter = Driven::start(&scene, None);

    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [Event::LaunchConfiguration {
            configuration: None
        }]
    );
    assert_eq!(
        adapter.call(ops::Capture {
            tab_id: tab("tab-1"),
            target: None
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        adapter.call(ops::WindowRoom {
            tab_id: tab("tab-1"),
        }),
        Err(failed(
            ErrorCode::UnsupportedOperation,
            "this adapter does not support window_room"
        ))
    );
    assert!(matches!(
        adapter.call(ops::Start {}),
        Err(AdapterError::LaunchFailed(LaunchFailed {
            cause: LaunchFailureCause::FileMissing,
            ..
        }))
    ));
    assert_eq!(
        adapter.call(ops::CheckHealth {}),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser is not running"
        ))
    );

    let (status, rest) = adapter.close();
    assert!(status.success());
    assert!(rest.is_empty(), "{rest:?}");
}

fn raw(message: &Value) -> Vec<u8> {
    let payload = message.to_string().into_bytes();
    let mut frame = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    frame.extend(payload);
    frame
}

#[test]
fn a_message_outside_the_schema_gets_a_violation_and_ends_the_adapter() {
    let scene = Scene::new("violation");
    let mut adapter = Driven::start(&scene, None);
    let unknown = json!({
        "type": "request",
        "request_id": 1,
        "operation": "no_such_operation",
        "deadline_ms": 1000,
        "arguments": {},
    });
    adapter
        .input
        .as_mut()
        .unwrap()
        .write_all(&raw(&unknown))
        .unwrap();

    let (status, rest) = adapter.rest();
    assert!(status.success());
    let [FromAdapter::Event(_), FromAdapter::Violation(notice)] = rest.as_slice() else {
        panic!("{rest:?}");
    };
    assert_eq!(notice.reason, "invalid_message");
}

#[test]
fn another_major_is_refused_and_the_adapter_exits() {
    let scene = Scene::new("refused");
    let mut child = scene.command(None).spawn().unwrap();
    let hello = json!({
        "type": "hello",
        "protocol": {"name": "betake-adapter", "major": MAJOR + 1, "minors": [0]},
    });
    let mut input = child.stdin.take().unwrap();
    input.write_all(&raw(&hello)).unwrap();
    let mut answer = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut answer)
        .unwrap();

    assert!(child.wait().unwrap().success());
    let refused: Value = serde_json::from_slice(&answer[4..]).unwrap();
    assert_eq!(refused["type"], "refused");
    assert_eq!(refused["error"]["code"], "incompatible_protocol");
    drop(input);
}

#[test]
fn both_wires_carry_requests_events_and_a_cancel_with_its_cleanup() {
    let scene = Scene::new("both-wires");
    let script = json!({
        "after_welcome": [{"event": {
            "name": "tab_opened", "tab": "popup", "url": "https://popup.test/", "title": "Popup",
        }}],
        "replies": [
            {"method": "ping", "repeat": true,
             "result": {"tabs": 1, "windows": 1, "file_choosers": 0}},
            open_tab_reply("first"),
            open_tab_reply("second"),
            {"method": "navigate", "params": {"tab": "first"},
             "send": [{"event": {
                 "name": "tab_navigated", "tab": "first", "url": "https://example.test/",
             }}],
             "result": {"tab": "first", "url": "https://example.test/", "title": "Example"}},
            {"method": "navigate", "params": {"tab": "second"}, "silent": true},
            {"method": "close_tab", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));

    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::LaunchConfiguration {
                configuration: None
            },
            Event::PageOpened {
                opened: PageOpened {
                    tab: Tab {
                        tab_id: tab("tab-1"),
                        url: "https://popup.test/".into(),
                        title: "Popup".into(),
                    },
                    opener_tab_id: None,
                    private: false,
                }
            },
        ]
    );

    let created = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    });
    assert_eq!(
        created,
        Ok(Tab {
            tab_id: tab("tab-2"),
            url: "about:blank".into(),
            title: String::new(),
        })
    );
    adapter.events.clear();
    let navigated = adapter.call(ops::Navigate {
        tab_id: tab("tab-2"),
        url: "https://example.test/".into(),
        wait_until: LoadState::Domcontentloaded,
    });
    assert_eq!(
        navigated,
        Ok(Tab {
            tab_id: tab("tab-2"),
            url: "https://example.test/".into(),
            title: "Example".into(),
        })
    );
    assert_eq!(
        adapter.events,
        [
            Event::TabNavigated {
                tab_id: tab("tab-2"),
                url: "https://example.test/".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-2"),
            },
        ]
    );

    let stuck = adapter.send(ops::CreateTab {
        url: Some("https://slow.test/".into()),
        tab_id: Some(tab("mine")),
        jar: None,
    });
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.session.cancel(&stuck).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&stuck), Err(AdapterError::Cancelled));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));

    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert_eq!(
        adapter.call(ops::CheckHealth {}),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser is not running"
        ))
    );
    let (status, rest) = adapter.close();
    assert!(status.success());
    assert!(rest.is_empty(), "{rest:?}");

    let requests = scene.requests();
    let methods: Vec<&str> = requests.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods.len(), 10, "{methods:?}");
    assert_eq!(&methods[..4], ["ping", "open_tab", "navigate", "open_tab"]);
    let mut middle = methods[4..7].to_vec();
    middle.sort_unstable();
    assert_eq!(middle, ["navigate", "ping", "ping"]);
    assert_eq!(&methods[7..], ["close_tab", "ping", "quit"]);
    let (_, slow) = requests[4..7]
        .iter()
        .find(|(method, _)| method == "navigate")
        .unwrap();
    assert_eq!(slow["tab"], "second");
    assert_eq!(slow["url"], "https://slow.test/");
    assert!(slow["timeoutMs"].as_u64().is_some_and(|ms| ms <= 30_000));
    assert_eq!(requests[7].1["tab"], "second");
    assert!(scene.browser_is_gone());
}

#[test]
fn an_event_written_with_its_response_always_precedes_the_result() {
    const ROUNDS: usize = 10_000;
    let scene = Scene::new("event-order");
    let script = json!({
        "replies": [
            open_tab_reply("only"),
            {"method": "ping", "repeat": true,
             "send": [{"event": {
                 "name": "tab_navigated", "tab": "only", "url": "https://example.test/$id",
             }}],
             "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let created = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    });
    assert!(created.is_ok());
    let first_ping = 2;

    let deadline = Some(DeadlineMs::new(60_000).unwrap());
    let ids: Vec<_> = (0..ROUNDS)
        .map(|round| {
            if round % 7 == 0 {
                adapter.session.send(ops::Sync {}, deadline).unwrap().id()
            } else {
                adapter
                    .session
                    .send(ops::CheckHealth {}, deadline)
                    .unwrap()
                    .id()
            }
        })
        .collect();
    adapter.flush();

    let mut navigated = BTreeSet::new();
    let mut changed = 0;
    let mut completed = 0;
    while completed < ROUNDS {
        match adapter.next() {
            Some(FromAdapter::Event(Event::TabNavigated { url, .. })) => {
                let id = url.strip_prefix("https://example.test/").unwrap();
                navigated.insert(id.parse::<usize>().unwrap());
            }
            Some(FromAdapter::Event(Event::DocumentChanged { .. })) => {
                changed += 1;
            }
            Some(FromAdapter::Completed(completion)) => {
                assert_eq!(completion.id(), ids[completed]);
                assert!(completion.into_outcome().failure().is_none());
                assert!(
                    navigated.contains(&(first_ping + completed)),
                    "result {completed} came before its event"
                );
                completed += 1;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(navigated.len(), ROUNDS);
    assert_eq!(changed, ROUNDS);
    assert!(adapter.close().0.success());
}

fn leaves_no_browser_behind(name: &str, end: impl FnOnce(&mut Driven), after: &[&str]) {
    let scene = Scene::new(name);
    let script = json!({
        "replies": [
            {"method": "ping", "repeat": true, "result": {}},
            open_tab_reply("only"),
            {"method": "navigate", "silent": true},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    adapter.send(ops::CreateTab {
        url: Some("https://slow.test/".into()),
        tab_id: None,
        jar: None,
    });
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));

    end(&mut adapter);
    let (status, rest) = adapter.rest();
    assert!(status.success());
    assert!(rest.is_empty(), "{rest:?}");
    let requests = scene.requests();
    let methods: Vec<&str> = requests.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods.len(), 4 + after.len(), "{methods:?}");
    assert_eq!(methods[0], "open_tab");
    let mut middle = methods[1..4].to_vec();
    middle.sort_unstable();
    assert_eq!(middle, ["navigate", "ping", "ping"]);
    assert_eq!(&methods[4..], after);
    assert!(scene.browser_is_gone());
}

#[test]
fn the_brokers_end_closing_early_stops_the_browser_and_writes_no_result() {
    leaves_no_browser_behind(
        "input-closed",
        |adapter| {
            adapter.input.take();
        },
        &["close_tab", "quit"],
    );
}

#[test]
fn a_termination_signal_stops_the_browser_and_writes_no_result() {
    leaves_no_browser_behind(
        "terminated",
        |adapter| {
            let pid = Pid::from_raw(i32::try_from(adapter.child.id()).unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
        },
        &["close_tab", "quit"],
    );
}

#[test]
fn a_write_error_on_the_brokers_side_stops_the_browser() {
    leaves_no_browser_behind(
        "output-closed",
        |adapter| {
            adapter.output.take();
            adapter.send(ops::Sync {});
        },
        &["ping", "close_tab", "quit"],
    );
}

#[test]
fn a_browser_that_dies_fails_its_request_and_the_next_start_replaces_it() {
    let scene = Scene::new("browser-lost");
    let script = json!({
        "replies": [
            {"method": "open_tab", "silent": true, "exit": 3},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));

    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let lost = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    });
    assert_eq!(
        lost,
        Err(AdapterError::DriverFailure(DriverFailure {
            stage: DiagnosticStage::Transport,
            cause: SanitizedCause::EngineTransportFailure,
            code: ErrorCode::BrowserCrashed,
            detail: "the browser channel closed".into(),
        }))
    );
    assert_eq!(
        adapter.call(ops::CheckHealth {}),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser is not running"
        ))
    );
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));

    let (status, rest) = adapter.close();
    assert!(status.success());
    assert!(rest.is_empty(), "{rest:?}");
    let record = scene.record();
    let browsers: Vec<&Value> = record
        .iter()
        .filter_map(|line| line.get("connected"))
        .collect();
    assert_eq!(browsers.len(), 2);
    assert_ne!(browsers[0], browsers[1]);
    assert!(scene.browser_is_gone());
}

#[test]
fn a_browser_that_speaks_another_version_fails_the_start_and_is_closed() {
    let scene = Scene::new("other-version");
    let script = json!({
        "hello": {"type": "hello", "protocol": "betake-firefox", "versions": [2]},
    });
    let mut adapter = Driven::start(&scene, Some(&script));

    assert_eq!(
        adapter.call(ops::Start {}),
        Err(AdapterError::LaunchFailed(LaunchFailed {
            cause: LaunchFailureCause::DriverProtocolIncompatible,
            detail: "the browser's driver speaks no protocol version this broker supports".into(),
        }))
    );
    assert!(scene.browser_is_gone());
    assert!(adapter.close().0.success());
}

struct Pumped {
    input: tokio::process::ChildStdin,
    output: tokio::process::ChildStdout,
    session: BrokerSession,
}

impl Pumped {
    async fn flush(&mut self) {
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                self.input.write_all(chunk).await.unwrap();
            }
        }
        self.input.flush().await.unwrap();
    }

    async fn next(&mut self) -> FromAdapter {
        loop {
            if let Some(message) = self.session.poll_message().unwrap() {
                return message;
            }
            let buffer = self.session.buffer_mut();
            buffer.reserve(READ_BYTES);
            let read = self.output.read_buf(buffer).await.unwrap();
            assert_ne!(read, 0, "the adapter closed its output");
        }
    }

    async fn result<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        loop {
            match self.next().await {
                FromAdapter::Event(_) => {}
                FromAdapter::Completed(completion) => return ticket.claim(completion).unwrap(),
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => {
                    panic!("no result for request {}: {other:?}", ticket.id())
                }
            }
        }
    }

    async fn call<C: Call>(&mut self, call: C) -> Outcome<C::Output> {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(30_000).unwrap()))
            .unwrap();
        self.flush().await;
        self.result(&ticket).await
    }
}

fn result_frame_bytes(request: u64, tab: &Tab) -> usize {
    json!({
        "type": "result",
        "request_id": request,
        "status": "succeeded",
        "result": {"tab_id": tab.tab_id.as_str(), "url": tab.url, "title": tab.title},
    })
    .to_string()
    .len()
}

#[tokio::test(flavor = "current_thread")]
async fn from_tokio_the_largest_frames_pass_each_way() {
    let scene = Scene::new("largest-frames");
    let blank = Tab {
        tab_id: tab("tab-1"),
        url: String::new(),
        title: String::new(),
    };
    let url_bytes = MAX_FRAME_BYTES - result_frame_bytes(3, &blank);
    let script = json!({
        "replies": [{"method": "open_tab", "result": {"tab": "big", "title": ""},
                     "fill": {"url": url_bytes}}],
    });
    let mut child = tokio::process::Command::from(scene.command(Some(&script)))
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut adapter = Pumped {
        input: child.stdin.take().unwrap(),
        output: child.stdout.take().unwrap(),
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
    };
    adapter.flush().await;
    assert!(matches!(adapter.next().await, FromAdapter::Welcomed(_)));
    assert_eq!(adapter.call(ops::Start {}).await, Ok(()));

    let uploaded = adapter
        .call(ops::Upload {
            tab_id: tab("tab-1"),
            file: UploadFile {
                name: "large.bin".into(),
                content: Bytes::from(vec![7; MAX_FRAME_BYTES]),
            },
            target: ElementTarget::new("[0,\"d\",\"e\"]").unwrap(),
        })
        .await;
    assert_eq!(
        uploaded,
        Err(failed(
            ErrorCode::UnsupportedOperation,
            "this adapter does not support upload"
        ))
    );

    let created = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .await
        .unwrap();
    assert_eq!(created.url.len(), url_bytes);
    assert!(created.url.bytes().all(|byte| byte == b'u'));
    assert_eq!(result_frame_bytes(3, &created), MAX_FRAME_BYTES);
    assert_eq!(adapter.call(ops::Sync {}).await, Ok(()));

    drop(adapter);
    assert!(child.wait().await.unwrap().success());
}

const SHORT_DEADLINE_MS: i64 = 25;
const PROMPTLY: Duration = Duration::from_millis(900);

#[test]
fn a_start_with_a_short_deadline_ends_promptly_while_the_browser_connects_or_shakes_hands() {
    for (name, script) in [
        ("short-start-socket", json!({"connect_after_ms": 5_000})),
        ("short-start-handshake", json!({"hello": null})),
    ] {
        let scene = Scene::new(name);
        let mut adapter = Driven::start(&scene, Some(&script));
        let (started, took) = adapter.timed(ops::Start {}, SHORT_DEADLINE_MS);
        assert_eq!(started, Err(AdapterError::DeadlineExpired), "{name}");
        assert!(took < PROMPTLY, "{name} took {took:?}");
        assert_eq!(
            adapter.call(ops::CheckHealth {}),
            Err(failed(
                ErrorCode::BrowserCrashed,
                "the browser is not running"
            ))
        );
        assert!(adapter.close().0.success());
    }
}

#[test]
fn an_engine_call_ends_at_the_deadline_without_a_grace_period() {
    let scene = Scene::new("short-engine-call");
    let script = json!({
        "replies": [
            {"method": "open_tab", "delay_ms": 1_500,
             "result": {"tab": "late", "url": "about:blank", "title": ""}},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let create = ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    };
    let (created, took) = adapter.timed(create, SHORT_DEADLINE_MS);
    assert_eq!(created, Err(AdapterError::DeadlineExpired));
    assert!(took < PROMPTLY, "took {took:?}");
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().0.success());
    let requests = scene.requests();
    assert!(
        requests[0].1["timeoutMs"]
            .as_u64()
            .is_some_and(|ms| ms <= 25)
    );
    assert_eq!(scene.methods(), ["open_tab", "ping", "close_tab", "quit"]);
    assert_eq!(requests[2].1, json!({"tab": "late"}));
}

#[test]
fn a_request_whose_deadline_passes_while_it_waits_its_turn_is_not_run() {
    let scene = Scene::new("expired-in-line");
    let script = json!({
        "connect_after_ms": 1_000,
        "replies": [{"method": "ping", "repeat": true, "result": {}}],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    let starting = adapter.send(ops::Start {});
    let (stopped, took) = adapter.timed(ops::Stop {}, SHORT_DEADLINE_MS);
    assert_eq!(stopped, Err(AdapterError::DeadlineExpired));
    assert!(took < PROMPTLY, "took {took:?}");
    assert_eq!(adapter.result(&starting), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert!(adapter.close().0.success());
    let methods: Vec<String> = scene
        .requests()
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(methods, ["ping", "quit"]);
}

#[test]
fn a_stalled_cleanup_does_not_hold_up_the_exit_when_the_brokers_end_closes() {
    let scene = Scene::new("stalled-cleanup");
    let script = json!({
        "replies": [
            {"method": "ping", "repeat": true, "result": {}},
            open_tab_reply("only"),
            {"method": "navigate", "silent": true},
            {"method": "close_tab", "silent": true},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    adapter.send(ops::CreateTab {
        url: Some("https://slow.test/".into()),
        tab_id: None,
        jar: None,
    });
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));

    let closed = Instant::now();
    let (status, rest) = adapter.close();
    let took = closed.elapsed();
    assert!(status.success());
    assert!(rest.is_empty(), "{rest:?}");
    assert!(took < Duration::from_secs(5), "took {took:?}");
    let requests = scene.requests();
    let methods: Vec<&str> = requests.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods.len(), 6, "{methods:?}");
    assert_eq!(methods[0], "open_tab");
    let mut middle = methods[1..4].to_vec();
    middle.sort_unstable();
    assert_eq!(middle, ["navigate", "ping", "ping"]);
    assert_eq!(&methods[4..], ["close_tab", "quit"]);
    assert!(scene.browser_is_gone());
}

#[test]
fn a_browser_that_exits_on_the_sync_ping_fails_the_sync() {
    let scene = Scene::new("sync-lost");
    let script = json!({"replies": [{"method": "ping", "silent": true, "exit": 0}]});
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(
        adapter.call(ops::Sync {}),
        Err(AdapterError::DriverFailure(DriverFailure {
            stage: DiagnosticStage::Transport,
            cause: SanitizedCause::EngineTransportFailure,
            code: ErrorCode::BrowserCrashed,
            detail: "the browser channel closed".into(),
        }))
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.close().0.success());
}

#[test]
fn two_creates_for_the_same_tab_id_open_one_tab() {
    let scene = Scene::new("same-tab-id");
    let script = json!({"replies": [open_tab_reply("first"), open_tab_reply("second")]});
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let create = || ops::CreateTab {
        url: None,
        tab_id: Some(tab("mine")),
        jar: None,
    };
    let first = adapter
        .session
        .send(create(), Some(DeadlineMs::new(30_000).unwrap()))
        .unwrap();
    let second = adapter
        .session
        .send(create(), Some(DeadlineMs::new(30_000).unwrap()))
        .unwrap();
    adapter.flush();

    let (first, second) = adapter.either(&first, &second);
    assert_eq!(
        first,
        Ok(Tab {
            tab_id: tab("mine"),
            url: "about:blank".into(),
            title: String::new(),
        })
    );
    assert_eq!(
        second,
        Err(failed(
            ErrorCode::BrowserStateChanged,
            "the tab ID is already in use"
        ))
    );
    assert!(adapter.close().0.success());
    assert_eq!(scene.methods(), ["open_tab", "quit"]);
}

#[test]
fn a_close_cancelled_before_it_runs_keeps_the_tab() {
    let scene = Scene::new("close-cancelled");
    let script = json!({
        "replies": [
            open_tab_reply("only"),
            {"method": "navigate", "result": {"tab": "only", "url": "https://kept.test/", "title": ""}},
            {"method": "close_tab", "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let created = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    });
    let tab_id = created.unwrap().tab_id;
    let closing = adapter
        .session
        .send(
            ops::CloseTab {
                tab_id: tab_id.clone(),
            },
            Some(DeadlineMs::new(30_000).unwrap()),
        )
        .unwrap();
    assert!(adapter.session.cancel(&closing).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&closing), Err(AdapterError::Cancelled));

    let navigated = adapter.call(ops::Navigate {
        tab_id: tab_id.clone(),
        url: "https://kept.test/".into(),
        wait_until: LoadState::Domcontentloaded,
    });
    assert_eq!(
        navigated.map(|tab| tab.url),
        Ok("https://kept.test/".into())
    );
    assert_eq!(adapter.call(ops::CloseTab { tab_id }), Ok(()));
    assert!(adapter.close().0.success());
    assert_eq!(
        scene.methods(),
        ["open_tab", "navigate", "close_tab", "quit"]
    );
}

#[test]
fn a_tab_that_opens_after_its_create_was_cancelled_is_closed() {
    let scene = Scene::new("late-open");
    let script = json!({
        "replies": [
            {"method": "open_tab", "defer": true,
             "result": {"tab": "late", "url": "about:blank", "title": ""}},
            {"method": "ping", "repeat": true, "result": {}},
            {"method": "close_tab", "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let creating = adapter.send(ops::CreateTab {
        url: None,
        tab_id: Some(tab("mine")),
        jar: None,
    });
    scene.await_request("open_tab");
    assert!(adapter.session.cancel(&creating).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&creating), Err(AdapterError::Cancelled));

    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().0.success());
    let requests = scene.requests();
    assert_eq!(scene.methods(), ["open_tab", "ping", "close_tab", "quit"]);
    assert_eq!(requests[2].1, json!({"tab": "late"}));
}

#[test]
fn a_failed_load_and_a_refused_url_fail_as_the_python_driver_does() {
    let scene = Scene::new("navigation-errors");
    let script = json!({
        "replies": [
            open_tab_reply("only"),
            {"method": "navigate", "params": {"url": "https://nowhere.invalid/"},
             "error": {"class": "navigation_failed", "status": "NS_ERROR_UNKNOWN_HOST"}},
            {"method": "navigate", "params": {"url": "bogus:url"},
             "error": {"class": "invalid_url"}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let tab_id = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap()
        .tab_id;
    let mut navigate = |url: &str| {
        adapter.call(ops::Navigate {
            tab_id: tab_id.clone(),
            url: url.into(),
            wait_until: LoadState::Domcontentloaded,
        })
    };
    assert_eq!(
        navigate("https://nowhere.invalid/"),
        Err(AdapterError::NavigationFailed(NavigationFailed {
            reason: NavigationFailureReason::NameNotResolved,
        }))
    );
    assert_eq!(
        navigate("bogus:url"),
        Err(AdapterError::DriverFailure(DriverFailure {
            stage: DiagnosticStage::TargetValidation,
            cause: SanitizedCause::InvalidTarget,
            code: ErrorCode::InvalidTarget,
            detail: "the browser cannot load this URL".into(),
        }))
    );
    assert!(adapter.close().0.success());
}

#[test]
fn a_browser_timeout_on_open_tab_fails_the_create_and_leaves_nothing_to_clean_up() {
    let scene = Scene::new("open-timeout");
    let script = json!({
        "replies": [
            {"method": "open_tab", "error": {"class": "timeout"}},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut command = scene.command(Some(&script));
    command.stderr(std::fs::File::create(scene.path("stderr")).unwrap());
    let mut adapter = Driven::spawn(&mut command);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let created = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: None,
    });
    assert_eq!(created, Err(AdapterError::DeadlineExpired));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.close().0.success());
    let stderr = std::fs::read_to_string(scene.path("stderr")).unwrap();
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(scene.methods(), ["open_tab", "ping", "quit"]);
}

#[test]
fn a_close_cancelled_after_it_reached_the_browser_frees_the_tab_id_once_the_tab_closes() {
    let scene = Scene::new("close-cancelled-late");
    let script = json!({
        "replies": [
            open_tab_reply("first"),
            {"method": "close_tab", "defer": true, "result": {}},
            {"method": "ping", "repeat": true, "result": {}},
            open_tab_reply("second"),
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let create = || ops::CreateTab {
        url: None,
        tab_id: Some(tab("mine")),
        jar: None,
    };
    assert!(adapter.call(create()).is_ok());
    let closing = adapter.send(ops::CloseTab {
        tab_id: tab("mine"),
    });
    scene.await_request("close_tab");
    assert!(adapter.session.cancel(&closing).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&closing), Err(AdapterError::Cancelled));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));

    let navigated = adapter.call(ops::Navigate {
        tab_id: tab("mine"),
        url: "https://closed.test/".into(),
        wait_until: LoadState::Domcontentloaded,
    });
    assert_eq!(
        navigated,
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        adapter.call(create()),
        Ok(Tab {
            tab_id: tab("mine"),
            url: "about:blank".into(),
            title: String::new(),
        })
    );
    assert!(adapter.close().0.success());
    assert_eq!(
        scene.methods(),
        ["open_tab", "close_tab", "ping", "open_tab", "quit"]
    );
}

#[test]
fn a_late_close_reply_leaves_the_tab_that_took_over_its_tab_id() {
    let scene = Scene::new("close-replaced");
    let script = json!({
        "replies": [
            open_tab_reply("first"),
            {"method": "close_tab", "params": {"tab": "first"}, "defer": true, "result": {}},
            {"method": "ping", "keep_deferred": true,
             "send": [{"event": {"name": "tab_closed", "tab": "first"}}], "result": {}},
            {"method": "open_tab", "keep_deferred": true,
             "result": {"tab": "second", "url": "about:blank", "title": ""}},
            {"method": "ping", "repeat": true, "result": {}},
            {"method": "close_tab", "params": {"tab": "second"}, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let create = || ops::CreateTab {
        url: None,
        tab_id: Some(tab("mine")),
        jar: None,
    };
    let close = || ops::CloseTab {
        tab_id: tab("mine"),
    };
    assert!(adapter.call(create()).is_ok());
    let first_close = adapter.send(close());
    scene.await_request("close_tab");
    let second_close = adapter.send(close());
    assert!(adapter.session.cancel(&second_close).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&second_close), Err(AdapterError::Cancelled));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.call(create()).map(|tab| tab.tab_id),
        Ok(tab("mine"))
    );

    let syncing = adapter.send(ops::Sync {});
    assert_eq!(adapter.either(&first_close, &syncing), (Ok(()), Ok(())));
    assert_eq!(adapter.call(close()), Ok(()));
    assert!(adapter.close().0.success());
    assert_eq!(
        scene.methods(),
        [
            "open_tab",
            "close_tab",
            "ping",
            "open_tab",
            "ping",
            "close_tab",
            "quit"
        ]
    );
    assert_eq!(scene.requests()[5].1["tab"], "second");
}

#[test]
fn closes_of_a_tab_the_browser_never_closes_wait_on_one_close_tab() {
    let scene = Scene::new("close-unanswered");
    let script = json!({
        "replies": [
            open_tab_reply("stuck"),
            {"method": "close_tab", "repeat": true, "silent": true},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, Some(&script));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let tab_id = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap()
        .tab_id;
    let close = || ops::CloseTab {
        tab_id: tab_id.clone(),
    };
    let cancelled = adapter.send(close());
    scene.await_request("close_tab");
    assert!(adapter.session.cancel(&cancelled).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&cancelled), Err(AdapterError::Cancelled));
    for _ in 0..5 {
        let (closed, _) = adapter.timed(close(), SHORT_DEADLINE_MS);
        assert_eq!(closed, Err(AdapterError::DeadlineExpired));
    }
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.close().0.success());
    assert_eq!(scene.methods(), ["open_tab", "close_tab", "ping", "quit"]);
}

fn not_running() -> AdapterError {
    failed(ErrorCode::BrowserCrashed, "the browser is not running")
}

fn slow_to_quit() -> Value {
    json!({"replies": [{"method": "quit", "delay_ms": 2_000, "result": {}, "exit": 0}]})
}

#[test]
fn a_stop_with_a_short_deadline_ends_promptly_and_the_browser_still_leaves() {
    let scene = Scene::new("short-stop");
    let mut adapter = Driven::start(&scene, Some(&slow_to_quit()));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let (stopped, took) = adapter.timed(ops::Stop {}, SHORT_DEADLINE_MS);
    assert_eq!(stopped, Err(AdapterError::DeadlineExpired));
    assert!(took < PROMPTLY, "took {took:?}");
    assert_eq!(adapter.call(ops::CheckHealth {}), Err(not_running()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(scene.browser_is_gone());
    assert!(adapter.close().0.success());
    assert_eq!(scene.methods(), ["quit"]);
}

#[test]
fn a_recover_whose_deadline_passes_while_the_browser_quits_starts_no_replacement() {
    let scene = Scene::new("short-recover");
    let mut adapter = Driven::start(&scene, Some(&slow_to_quit()));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let (recovered, took) = adapter.timed(ops::Recover {}, SHORT_DEADLINE_MS);
    assert_eq!(recovered, Err(AdapterError::DeadlineExpired));
    assert!(took < PROMPTLY, "took {took:?}");
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Err(not_running()));
    assert!(adapter.close().0.success());
    let record = scene.record();
    let browsers = record.iter().filter(|line| line.get("connected").is_some());
    assert_eq!(browsers.count(), 1);
    assert!(scene.browser_is_gone());
}
