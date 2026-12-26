#![cfg(test)]

use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use betake_adapter_protocol::types::{
    BrowserMode, Dialog, DialogKind, Frame, LaunchConfiguration, LoadState, PageLoad, Tab,
};
use betake_adapter_protocol::{
    AnyOutcome, Bytes, Call, DeadlineMs, ElementTarget, EncodeError, Event, Operation, Reply,
    Request, RequestId, SendError, StreamId, TabId, ops,
};
use betake_broker::adapter_client::{
    AdapterCommand, ConnectError, EngineDriver, EngineError, EngineEvents, EngineLink, LinkEnd,
    Waits, connect,
};
use betake_core::{
    Capability, Deadline, ErrorCode, LaunchFailureCause, Monotonic, MonotonicSource, Span,
};
use serde_json::{Value, json};
use tokio::task::{JoinHandle, LocalSet};

const WATCHDOG: Duration = Duration::from_secs(60);
const URL: &str = "https://example.test/";
const SHORT: Duration = Duration::from_millis(300);

struct TestClock(Cell<Monotonic>);

impl MonotonicSource for TestClock {
    fn now(&self) -> Monotonic {
        self.0.get()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Event(Event),
    StreamLost(StreamId),
}

struct Recorder(Rc<RefCell<Vec<Seen>>>);

impl EngineEvents for Recorder {
    fn event(&mut self, event: Event) {
        self.0.borrow_mut().push(Seen::Event(event));
    }

    fn stream_lost(&mut self, stream: StreamId) {
        self.0.borrow_mut().push(Seen::StreamLost(stream));
    }
}

struct Fake {
    directory: PathBuf,
}

fn fake_adapter() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_betake-broker")).with_file_name("betake-fake-adapter");
    assert!(
        path.is_file(),
        "betake-fake-adapter is not built beside betake-broker; run the whole workspace's tests, or cargo build --locked --bins first"
    );
    path
}

impl Fake {
    fn new(name: &str, script: &Value) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("adapter-client-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("script.json"), script.to_string()).unwrap();
        Self { directory }
    }

    fn arguments(&self) -> Vec<PathBuf> {
        vec![
            fake_adapter(),
            self.directory.join("script.json"),
            "--record".into(),
            self.directory.join("record.jsonl"),
        ]
    }

    fn command(&self) -> AdapterCommand {
        let mut arguments = self.arguments();
        AdapterCommand::new(arguments.remove(0), arguments)
    }

    fn command_ignoring_closed_input(&self) -> AdapterCommand {
        let mut arguments = vec!["-c".into(), "\"$@\"; exec sleep 120".into(), "sh".into()];
        arguments.extend(self.arguments());
        AdapterCommand::new("sh", arguments)
    }

    fn command_through_shell(&self, before: &str, first: &Path) -> AdapterCommand {
        let mut arguments = vec![
            "-c".into(),
            PathBuf::from(format!("{before}; exec \"$@\"")),
            first.to_path_buf(),
        ];
        arguments.extend(self.arguments());
        AdapterCommand::new("sh", arguments)
    }

    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.join("record.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["received"].take())
            .collect()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "each test joins or aborts its driver, which needs the task's own handle"
)]
fn spawn_joinable<F>(task: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    tokio::task::spawn_local(task)
}

struct Engine {
    link: EngineLink,
    driver: JoinHandle<LinkEnd>,
    seen: Rc<RefCell<Vec<Seen>>>,
    clock: Rc<TestClock>,
}

impl Engine {
    async fn start(command: &AdapterCommand) -> Self {
        Self::connect(command).await.unwrap()
    }

    async fn connect(command: &AdapterCommand) -> Result<Self, ConnectError> {
        let (engine, driver) = Self::unstarted(command).await?;
        Ok(Self {
            driver: spawn_joinable(async { driver.run().await.unwrap() }),
            ..engine
        })
    }

    async fn unstarted(command: &AdapterCommand) -> Result<(Self, EngineDriver), ConnectError> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let clock = Rc::new(TestClock(Cell::new(Monotonic::from_micros(1_200_000))));
        let (link, driver) = connect(
            command,
            Rc::clone(&clock) as Rc<dyn MonotonicSource>,
            Box::new(Recorder(Rc::clone(&seen))),
        )
        .await?;
        Ok((
            Self {
                link,
                driver: spawn_joinable(std::future::pending()),
                seen,
                clock,
            },
            driver,
        ))
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.borrow().clone()
    }

    async fn close(self) -> LinkEnd {
        self.link.close();
        self.driver.await.unwrap()
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test outside the broker bounds its scenario on real time"
)]
fn run<F: Future>(scenario: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(LocalSet::new().run_until(async {
        tokio::time::timeout(WATCHDOG, scenario)
            .await
            .expect("the scenario did not finish")
    }))
}

fn deadline() -> Deadline {
    Deadline::new(Monotonic::from_micros(0), 5_000)
}

fn tab() -> TabId {
    TabId::new("tab-1")
}

fn settle() -> ops::Settle {
    ops::Settle {
        tab_id: tab(),
        include_frames: false,
        quiet_ms: 500,
        timeout_ms: 10_000,
    }
}

fn get_url() -> ops::GetUrl {
    ops::GetUrl { tab_id: tab() }
}

fn sent(received: &[Value]) -> Vec<(String, Value)> {
    received
        .iter()
        .map(|message| {
            let kind = message["type"].as_str().unwrap();
            match kind {
                "request" => (
                    format!("request {}", message["operation"].as_str().unwrap()),
                    message["request_id"].clone(),
                ),
                "cancel" => ("cancel".into(), message["request_id"].clone()),
                other => (other.into(), Value::Null),
            }
        })
        .collect()
}

fn names(sent: &[(String, Value)]) -> Vec<(&str, Value)> {
    sent.iter()
        .map(|(name, id)| (name.as_str(), id.clone()))
        .collect()
}

#[test]
fn a_refused_handshake_names_the_refusal_and_leaves_no_link() {
    let fake = Fake::new("refused", &json!({"welcome": {"major": 3}}));

    let refusal = run(async { Engine::connect(&fake.command()).await.err().unwrap() });

    assert_eq!(refusal.to_string(), "the fake adapter speaks major 3");
    assert_eq!(
        refusal.cause(),
        Some(LaunchFailureCause::DriverProtocolIncompatible)
    );
    assert_eq!(
        fake.received(),
        [json!({
            "type": "hello",
            "protocol": {
                "name": betake_adapter_protocol::PROTOCOL,
                "major": betake_adapter_protocol::MAJOR,
                "minors": betake_adapter_protocol::MINORS,
            },
        })]
    );
}

#[test]
fn an_adapter_that_cannot_start_or_leaves_before_its_welcome_gives_no_link() {
    let absent = AdapterCommand::new("/nonexistent/betake-adapter", Vec::<PathBuf>::new());
    let leaving = AdapterCommand::new("sh", ["-c", "exit 0"]);

    let (cannot_start, left) = run(async {
        (
            Engine::connect(&absent).await.err().unwrap(),
            Engine::connect(&leaving).await.err().unwrap(),
        )
    });

    assert!(matches!(cannot_start, ConnectError::Spawn(_)));
    assert!(
        cannot_start
            .to_string()
            .starts_with("the browser adapter could not start: ")
    );
    assert_eq!(
        (left.to_string().as_str(), left.cause()),
        (
            "the browser adapter exited before its welcome",
            Some(LaunchFailureCause::ChannelRefused)
        )
    );
}

#[test]
fn a_handshake_ends_when_the_adapter_exits_or_stays_silent_while_its_output_stays_open() {
    let fake = Fake::new("silent", &json!({}));
    let holder = fake.directory.join("holder.pid");
    let exits = AdapterCommand::new(
        "sh",
        [
            "-c".into(),
            "sleep 120 & echo $! > \"$0\"".into(),
            holder.clone().into_os_string(),
        ],
    );
    let silent = AdapterCommand::new("sh", ["-c", "exec sleep 120"]).waiting(Waits {
        welcome: SHORT,
        exit: SHORT,
        ..Waits::default()
    });

    let (exited, unanswered) = run(async {
        (
            Engine::connect(&exits).await.err().unwrap(),
            Engine::connect(&silent).await.err().unwrap(),
        )
    });
    let stopped = std::process::Command::new("kill")
        .arg(std::fs::read_to_string(&holder).unwrap().trim())
        .status()
        .unwrap();

    assert!(matches!(exited, ConnectError::NoWelcome), "{exited}");
    assert_eq!(
        (unanswered.to_string().as_str(), unanswered.cause()),
        (
            "the browser adapter sent no welcome in time",
            Some(LaunchFailureCause::Timeout)
        )
    );
    assert!(stopped.success());
}

#[test]
fn an_adapter_that_ignores_its_closed_input_is_killed_after_a_refusal_a_close_or_a_break() {
    let waits = Waits {
        exit: SHORT,
        ..Waits::default()
    };
    let refusing = Fake::new("refusing-lingers", &json!({"welcome": {"major": 3}}));
    let closing = Fake::new(
        "closing-lingers",
        &json!({"replies": [{"operation": "sync", "result": null}]}),
    );
    let breaking = Fake::new(
        "breaking-lingers",
        &json!({
            "replies": [{
                "operation": "get_url",
                "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}],
                "result": URL,
            }],
        }),
    );

    let (refusal, closed, broken) = run(async {
        let refusal = Engine::connect(&refusing.command_ignoring_closed_input().waiting(waits))
            .await
            .err()
            .unwrap();
        let engine = Engine::start(&closing.command_ignoring_closed_input().waiting(waits)).await;
        assert_eq!(
            engine.link.send(ops::Sync {}, &deadline()).unwrap().await,
            Ok(())
        );
        let closed = engine.close().await;
        let engine = Engine::start(&breaking.command_ignoring_closed_input().waiting(waits)).await;
        let reading = engine.link.send(get_url(), &deadline()).unwrap();
        assert!(matches!(reading.await, Err(EngineError::Violation(_))));
        (refusal, closed, engine.driver.await.unwrap())
    });

    assert_eq!(refusal.to_string(), "the fake adapter speaks major 3");
    assert_eq!((closed, broken), (LinkEnd::Closed, LinkEnd::BrokeProtocol));
}

#[test]
fn a_result_resolves_after_the_events_sent_before_it_are_applied() {
    let configuration = json!({
        "browser_mode": "headless",
        "browser_build": "build-1",
        "addons": [],
        "identity_digest": "digest",
    });
    let load = json!({"url": URL, "status": 200});
    let dialog = json!({"kind": "confirm", "message": "Sure?", "default_value": ""});
    let fake = Fake::new(
        "ordering",
        &json!({
            "welcome": {
                "engine": {"name": "fake", "version": "7"},
                "capabilities": ["core", "input", "dialogs"],
            },
            "after_welcome": [
                {"event": "launch_configuration", "data": {"configuration": configuration}},
            ],
            "replies": [
                {
                    "operation": "navigate",
                    "send": [
                        {"event": "tab_navigated", "data": {"tab_id": "tab-1", "url": URL}},
                        {"event": "page_loaded", "data": {"tab_id": "tab-1", "load": load}},
                        {
                            "event": "network_request_started",
                            "data": {"tab_id": "tab-1", "request": "first"},
                        },
                    ],
                    "result": {"tab_id": "tab-1", "url": URL, "title": "Example"},
                },
                {
                    "operation": "click",
                    "send": [
                        {"event": "input_visible", "data": {"request_id": "$request_id"}},
                        {
                            "event": "dialog_opened",
                            "data": {"tab_id": "tab-1", "dialog": dialog, "held": true},
                        },
                        {
                            "event": "network_request_ended",
                            "data": {"tab_id": "tab-1", "request": "first"},
                        },
                        {
                            "event": "network_request_started",
                            "data": {"tab_id": "tab-1", "request": "second"},
                        },
                    ],
                    "result": null,
                },
            ],
        }),
    );
    let configuration = LaunchConfiguration {
        browser_mode: BrowserMode::Headless,
        browser_build: "build-1".into(),
        addons: Vec::new(),
        identity_digest: "digest".into(),
    };
    let load = PageLoad {
        url: URL.into(),
        status: Some(200),
    };
    let dialog = Dialog {
        kind: DialogKind::Confirm,
        message: "Sure?".into(),
        default_value: String::new(),
    };
    let before_navigate_result = [
        Seen::Event(Event::LaunchConfiguration {
            configuration: Some(configuration.clone()),
        }),
        Seen::Event(Event::TabNavigated {
            tab_id: tab(),
            url: URL.into(),
        }),
        Seen::Event(Event::PageLoaded {
            tab_id: tab(),
            load: load.clone(),
        }),
        Seen::Event(Event::NetworkRequestStarted {
            tab_id: tab(),
            request: "first".into(),
        }),
    ];
    let before_click_result = [
        Seen::Event(Event::InputVisible {
            request_id: RequestId::new(2).unwrap(),
        }),
        Seen::Event(Event::DialogOpened {
            tab_id: tab(),
            dialog: dialog.clone(),
            held: true,
        }),
        Seen::Event(Event::NetworkRequestEnded {
            tab_id: tab(),
            request: "first".into(),
        }),
        Seen::Event(Event::NetworkRequestStarted {
            tab_id: tab(),
            request: "second".into(),
        }),
    ];

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        assert_eq!(
            (link.engine().name.as_str(), link.engine().version.as_str()),
            ("fake", "7")
        );
        assert_eq!(
            link.capabilities().iter().collect::<Vec<_>>(),
            [Capability::Core, Capability::Input, Capability::Dialogs]
        );
        let navigate = link
            .send(
                ops::Navigate {
                    tab_id: tab(),
                    url: URL.into(),
                    wait_until: LoadState::Domcontentloaded,
                },
                &deadline(),
            )
            .unwrap();
        let click = link
            .send(
                ops::Click {
                    tab_id: tab(),
                    target: ElementTarget::new("e1").unwrap(),
                    point: None,
                },
                &deadline(),
            )
            .unwrap();

        assert_eq!(
            navigate.await,
            Ok(Tab {
                tab_id: tab(),
                url: URL.into(),
                title: "Example".into(),
            })
        );
        assert_eq!(engine.seen()[..4], before_navigate_result);
        assert_eq!(
            link.with_mirrors(|mirrors| (
                mirrors.launch_configuration().cloned(),
                mirrors.page_load_tab_ids(),
                mirrors.take_page_loads(&tab()),
                mirrors.page_load_tab_ids(),
            )),
            (Some(configuration), vec![tab()], vec![load], Vec::new())
        );

        assert_eq!(click.await, Ok(()));
        assert_eq!(
            engine.seen(),
            [before_navigate_result, before_click_result].concat()
        );
        let now = engine.clock.now();
        let later = now.saturating_add(Span::from_secs(2));
        assert_eq!(
            link.with_mirrors(|mirrors| (
                mirrors.open_dialog(&tab()).cloned(),
                mirrors.requests_in_flight(&tab(), Span::from_secs(1), now),
                mirrors.requests_in_flight(&tab(), Span::from_secs(1), later),
            )),
            (Some(dialog), 1, 0)
        );
        assert_eq!(engine.close().await, LinkEnd::Closed);
    });

    let received = fake.received();
    assert_eq!(
        names(&sent(&received)),
        [
            ("hello", Value::Null),
            ("request navigate", json!(1)),
            ("request click", json!(2)),
        ]
    );
    assert_eq!(
        [&received[1]["deadline_ms"], &received[2]["deadline_ms"]],
        [&json!(3_800), &json!(3_800)]
    );
}

#[test]
fn a_cancelled_request_gets_exactly_one_result() {
    let fake = Fake::new(
        "cancel",
        &json!({
            "replies": [
                {"operation": "settle", "await_cancel": true},
                {"operation": "get_url", "result": URL, "repeat": true},
                {"operation": "sync", "result": null, "repeat": true},
            ],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;

        drop(link.send(settle(), &deadline()).unwrap());
        assert_eq!(link.unanswered(), 1);
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!((link.unanswered(), link.ended()), (0, None));

        drop(link.send(get_url(), &deadline()).unwrap());
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!((link.unanswered(), link.ended()), (0, None));

        link.send(get_url(), &deadline()).unwrap().detach();
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!((link.unanswered(), link.ended()), (0, None));

        assert_eq!(
            link.send(get_url(), &deadline()).unwrap().await,
            Ok(URL.into())
        );
        assert_eq!(engine.seen(), []);
        assert_eq!(engine.close().await, LinkEnd::Closed);
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [
            ("hello", Value::Null),
            ("request settle", json!(1)),
            ("cancel", json!(1)),
            ("request sync", json!(2)),
            ("request get_url", json!(3)),
            ("cancel", json!(3)),
            ("request sync", json!(4)),
            ("request get_url", json!(5)),
            ("request sync", json!(6)),
            ("request get_url", json!(7)),
        ]
    );
}

#[test]
fn a_stream_opened_after_its_cancel_is_closed_without_reaching_the_caller() {
    let fake = Fake::new(
        "late-open",
        &json!({
            "welcome": {"capabilities": ["core", "frame_stream"]},
            "replies": [
                {"operation": "stream_frames_open", "result": null},
                {
                    "operation": "stream_close",
                    "send": [{
                        "event": "stream_frame",
                        "data": {"stream": 1, "frame": {"jpeg": 0, "width": 2, "height": 1}},
                        "attachments_hex": ["ffd8"],
                    }],
                    "result": null,
                },
                {"operation": "sync", "result": null, "repeat": true},
            ],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;

        drop(
            link.send(ops::StreamFramesOpen { tab_id: tab() }, &deadline())
                .unwrap(),
        );
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));

        assert_eq!(engine.seen(), []);
        assert_eq!((link.unanswered(), link.ended()), (0, None));
        assert_eq!(engine.close().await, LinkEnd::Closed);
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [
            ("hello", Value::Null),
            ("request stream_frames_open", json!(1)),
            ("cancel", json!(1)),
            ("request sync", json!(2)),
            ("request stream_close", json!(3)),
            ("request sync", json!(4)),
        ]
    );
}

#[test]
fn a_stream_open_dropped_before_or_after_its_result_arrives_is_closed() {
    let fake = Fake::new(
        "unclaimed-open",
        &json!({
            "welcome": {"capabilities": ["core", "frame_stream"]},
            "replies": [
                {"operation": "stream_frames_open", "result": null, "repeat": true},
                {"operation": "stream_close", "result": null, "repeat": true},
                {"operation": "sync", "result": null, "repeat": true},
            ],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;

        let settled = link
            .send(ops::StreamFramesOpen { tab_id: tab() }, &deadline())
            .unwrap();
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        drop(settled);
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));

        drop(
            link.send(ops::StreamFramesOpen { tab_id: tab() }, &deadline())
                .unwrap(),
        );
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));

        assert_eq!((link.unanswered(), link.ended()), (0, None));
        let seen = Rc::clone(&engine.seen);
        assert_eq!(engine.close().await, LinkEnd::Closed);
        assert_eq!(*seen.borrow(), []);
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [
            ("hello", Value::Null),
            ("request stream_frames_open", json!(1)),
            ("request sync", json!(2)),
            ("request stream_close", json!(3)),
            ("request sync", json!(4)),
            ("request stream_frames_open", json!(5)),
            ("cancel", json!(5)),
            ("request sync", json!(6)),
            ("request stream_close", json!(7)),
            ("request sync", json!(8)),
        ]
    );
}

#[test]
fn a_close_left_unanswered_past_the_deadline_of_its_open_breaks_the_protocol() {
    let fake = Fake::new(
        "unanswered-close",
        &json!({
            "welcome": {"capabilities": ["core", "frame_stream"]},
            "replies": [
                {"operation": "stream_frames_open", "result": null},
                {"operation": "stream_close", "await_cancel": true},
                {"operation": "sync", "result": null, "repeat": true},
            ],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        let opened_at = engine.clock.now();

        drop(
            link.send(
                ops::StreamFramesOpen { tab_id: tab() },
                &Deadline::new(opened_at, 100),
            )
            .unwrap(),
        );
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(link.ended(), None);

        engine
            .clock
            .0
            .set(Monotonic::from_micros(opened_at.as_micros() + 1_000_000));

        assert_eq!(engine.driver.await.unwrap(), LinkEnd::BrokeProtocol);
        assert!(matches!(
            link.send(ops::Sync {}, &deadline()).err(),
            Some(EngineError::Violation(_))
        ));
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [
            ("hello", Value::Null),
            ("request stream_frames_open", json!(1)),
            ("cancel", json!(1)),
            ("request sync", json!(2)),
            ("request stream_close", json!(3)),
            ("request sync", json!(4)),
        ]
    );
}

#[test]
fn a_lost_process_fails_every_request_in_flight_and_ends_every_stream() {
    let fake = Fake::new(
        "lost",
        &json!({
            "welcome": {"capabilities": ["core", "frame_stream"]},
            "replies": [
                {"operation": "stream_frames_open", "result": null},
                {"operation": "settle", "await_cancel": true},
                {
                    "operation": "check_health",
                    "send": [
                        {
                            "event": "stream_frame",
                            "data": {"stream": 1, "frame": {"jpeg": 0, "width": 2, "height": 1}},
                            "attachments_hex": ["ffd8"],
                        },
                        {"event": "page_closed", "data": {"tab_id": "tab-1"}},
                    ],
                    "exit": 3,
                },
            ],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        let open = link
            .send(ops::StreamFramesOpen { tab_id: tab() }, &deadline())
            .unwrap();
        let stream = StreamId::from(open.id());
        assert_eq!(open.await, Ok(()));

        let settling = link.send(settle(), &deadline()).unwrap();
        let checking = link.send(ops::CheckHealth {}, &deadline()).unwrap();
        let syncing = link.send(ops::Sync {}, &deadline()).unwrap();

        assert_eq!(settling.await, Err(EngineError::Lost));
        assert_eq!(
            engine.seen(),
            [
                Seen::Event(Event::StreamFrame {
                    stream,
                    frame: Frame {
                        jpeg: Bytes::from_static(&[0xff, 0xd8]),
                        width: 2,
                        height: 1,
                    },
                }),
                Seen::Event(Event::PageClosed { tab_id: tab() }),
                Seen::StreamLost(stream),
            ]
        );
        assert_eq!(checking.await, Err(EngineError::Lost));
        assert_eq!(syncing.await, Err(EngineError::Lost));
        assert_eq!((link.unanswered(), link.ended()), (0, Some(LinkEnd::Lost)));
        assert_eq!(
            link.send(ops::Sync {}, &deadline()).err(),
            Some(EngineError::Lost)
        );
        assert_eq!(engine.driver.await.unwrap(), LinkEnd::Lost);
    });
}

#[expect(
    clippy::disallowed_methods,
    reason = "the thread is held on real time so the runtime cannot see what the adapter wrote"
)]
fn hold_the_thread_until(done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("what the thread was held for did not happen");
}

fn answered(id: RequestId, outcome: AnyOutcome) -> Vec<u8> {
    Reply { id, outcome }.encode().unwrap().to_vec()
}

struct FailedWrite {
    written: Result<(), EngineError>,
    unwritten: Result<(), EngineError>,
    seen: Vec<Seen>,
    end: LinkEnd,
}

fn write_to_an_adapter_that_closed_its_input(
    name: &str,
    left: impl FnOnce(RequestId, RequestId) -> Vec<u8>,
) -> FailedWrite {
    let fake = Fake::new(
        name,
        &json!({
            "replies": [{
                "operation": "check_health",
                "send": [{"event": "page_closed", "data": {"tab_id": "tab-1"}}],
                "exit": 0,
            }],
        }),
    );
    let closed = fake.directory.join("closed");
    let answers = fake.directory.join("answers.bin");
    let written_id = RequestId::MIN;
    let unwritten_id = written_id.next().unwrap();
    std::fs::write(&answers, left(written_id, unwritten_id)).unwrap();
    let mut arguments = vec![
        "-c".into(),
        "answers=$1; shift; \"$@\"; cat \"$answers\"; exec <&-; : > \"$0\"; exec sleep 120".into(),
        closed.clone(),
        answers,
    ];
    arguments.extend(fake.arguments());
    let command = AdapterCommand::new("sh", arguments);

    run(async {
        let (engine, driver) = Engine::unstarted(&command).await.unwrap();
        let mut driving = pin!(driver.run());
        let checking = engine.link.send(ops::CheckHealth {}, &deadline()).unwrap();
        poll_fn(|context| {
            assert!(driving.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        hold_the_thread_until(|| closed.exists());
        let syncing = engine.link.send(ops::Sync {}, &deadline()).unwrap();
        assert_eq!((checking.id(), syncing.id()), (written_id, unwritten_id));
        let (end, (written, unwritten)) = tokio::join!(driving, async {
            let settled = (checking.await, syncing.await);
            engine.link.kill();
            settled
        });
        FailedWrite {
            written,
            unwritten,
            seen: engine.seen(),
            end: end.unwrap(),
        }
    })
}

#[test]
fn what_an_adapter_wrote_before_it_closed_its_input_is_applied_when_a_write_fails() {
    let failed = write_to_an_adapter_that_closed_its_input("closed-input", |written, _| {
        answered(written, AnyOutcome::CheckHealth(Ok(())))
    });

    assert_eq!(
        (failed.written, failed.unwritten, failed.end),
        (Ok(()), Err(EngineError::Lost), LinkEnd::Lost)
    );
    assert_eq!(
        failed.seen,
        [Seen::Event(Event::PageClosed { tab_id: tab() })]
    );
}

#[test]
fn a_result_for_a_request_whose_write_failed_breaks_the_protocol_after_earlier_results_apply() {
    let failed = write_to_an_adapter_that_closed_its_input("early-result", |written, unwritten| {
        [
            answered(written, AnyOutcome::CheckHealth(Ok(()))),
            answered(unwritten, AnyOutcome::Sync(Ok(()))),
        ]
        .concat()
    });

    assert!(
        matches!(failed.unwritten, Err(EngineError::Violation(_))),
        "{:?}",
        failed.unwritten
    );
    assert_eq!(
        (failed.written, failed.end),
        (Ok(()), LinkEnd::BrokeProtocol)
    );
    assert_eq!(
        failed.seen,
        [Seen::Event(Event::PageClosed { tab_id: tab() })]
    );
}

#[test]
fn a_process_that_exits_is_lost_while_another_still_holds_its_output() {
    let fake = Fake::new(
        "held-output",
        &json!({
            "replies": [{
                "operation": "check_health",
                "send": [{"event": "page_closed", "data": {"tab_id": "tab-1"}}],
                "exit": 0,
            }],
        }),
    );
    let holder = fake.directory.join("holder.pid");
    let command = fake.command_through_shell("sleep 120 2>/dev/null & echo $! > \"$0\"", &holder);

    let (failure, seen, end) = run(async {
        let engine = Engine::start(&command).await;
        let checking = engine.link.send(ops::CheckHealth {}, &deadline()).unwrap();
        (checking.await, engine.seen(), engine.driver.await.unwrap())
    });
    let stopped = std::process::Command::new("kill")
        .arg(std::fs::read_to_string(&holder).unwrap().trim())
        .status()
        .unwrap();

    assert_eq!((failure, end), (Err(EngineError::Lost), LinkEnd::Lost));
    assert_eq!(seen, [Seen::Event(Event::PageClosed { tab_id: tab() })]);
    assert!(stopped.success());
}

const NOISE: &str =
    "until grep -qs check_health \"$1\"; do sleep 0.001; done; while cat \"$2\"; do :; done";
const NOISE_EVENT: &[u8] = br#"{"type":"event","event":"page_closed","data":{"tab_id":"tab-1"}}"#;

#[test]
fn a_process_that_exits_is_lost_while_another_keeps_writing_to_its_output() {
    let fake = Fake::new(
        "noisy-output",
        &json!({"replies": [{"operation": "check_health", "exit": 0}]}),
    );
    let noise = fake.directory.join("noise.bin");
    let mut framed = u32::try_from(NOISE_EVENT.len())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    framed.extend_from_slice(NOISE_EVENT);
    std::fs::write(&noise, framed.repeat(4096)).unwrap();
    let holder = fake.directory.join("holder.pid");
    let mut arguments = vec![
        "-c".into(),
        PathBuf::from(format!(
            "holder=$1; record=$2; noise=$3; shift 3; sh -c '{NOISE}' sh \"$record\" \"$noise\" 2>/dev/null & echo $! > \"$holder\"; \"$@\"; sleep 0.5"
        )),
        "sh".into(),
        holder.clone(),
        fake.directory.join("record.jsonl"),
        noise,
    ];
    arguments.extend(fake.arguments());
    let command = AdapterCommand::new("sh", arguments);

    let (failure, end) = run(async {
        let engine = Engine::start(&command).await;
        let checking = engine.link.send(ops::CheckHealth {}, &deadline()).unwrap();
        (checking.await, engine.driver.await.unwrap())
    });
    let _ = std::process::Command::new("kill")
        .arg(std::fs::read_to_string(&holder).unwrap().trim())
        .status();

    assert_eq!((failure, end), (Err(EngineError::Lost), LinkEnd::Lost));
}

#[test]
fn an_adapter_that_stops_reading_its_input_is_lost_once_a_write_stalls() {
    let fake = Fake::new(
        "stops-reading",
        &json!({"replies": [{"operation": "check_health", "exit": 0}]}),
    );
    let command = fake.command_ignoring_closed_input().waiting(Waits {
        welcome: Waits::default().welcome,
        exit: SHORT,
        write: SHORT,
    });

    let (checking, navigating, end) = run(async {
        let engine = Engine::start(&command).await;
        let checking = engine.link.send(ops::CheckHealth {}, &deadline()).unwrap();
        let navigating = engine
            .link
            .send(
                ops::Navigate {
                    tab_id: tab(),
                    url: "x".repeat(1 << 20),
                    wait_until: LoadState::Domcontentloaded,
                },
                &deadline(),
            )
            .unwrap();
        (
            checking.await,
            navigating.await,
            engine.driver.await.unwrap(),
        )
    });

    assert_eq!(
        (checking, navigating, end),
        (
            Err(EngineError::Lost),
            Err(EngineError::Lost),
            LinkEnd::Lost
        )
    );
}

#[test]
fn an_adapter_that_outlives_its_closed_input_ends_when_killed() {
    let fake = Fake::new(
        "kill",
        &json!({"replies": [{"operation": "settle", "await_cancel": true}]}),
    );
    let command = AdapterCommand::new("sh", {
        let mut arguments = vec!["-c".into(), "\"$@\"; exec sleep 120".into(), "sh".into()];
        arguments.extend(fake.arguments());
        arguments
    });

    run(async {
        let engine = Engine::start(&command).await;
        let settling = engine.link.send(settle(), &deadline()).unwrap();

        engine.link.kill();

        assert_eq!(settling.await, Err(EngineError::Lost));
        assert_eq!(engine.driver.await.unwrap(), LinkEnd::Closed);
    });
}

#[test]
fn a_driver_dropped_before_it_runs_or_aborted_while_running_ends_its_link() {
    let fake = Fake::new(
        "dropped-driver",
        &json!({
            "welcome": {"capabilities": ["core", "frame_stream"]},
            "replies": [
                {"operation": "stream_frames_open", "result": null},
                {"operation": "settle", "await_cancel": true, "repeat": true},
            ],
        }),
    );

    let (unrun, aborted) = run(async {
        let (engine, driver) = Engine::unstarted(&fake.command()).await.unwrap();
        let settling = engine.link.send(settle(), &deadline()).unwrap();
        drop(driver);
        let unrun = (
            settling.await,
            engine.link.send(ops::Sync {}, &deadline()).err(),
            engine.link.ended(),
        );

        let engine = Engine::start(&fake.command()).await;
        let open = engine
            .link
            .send(ops::StreamFramesOpen { tab_id: tab() }, &deadline())
            .unwrap();
        let stream = StreamId::from(open.id());
        assert_eq!(open.await, Ok(()));
        let settling = engine.link.send(settle(), &deadline()).unwrap();
        engine.driver.abort();
        let aborted = (
            settling.await,
            engine.link.send(ops::Sync {}, &deadline()).err(),
            engine.link.ended(),
        );
        assert_eq!(engine.seen(), [Seen::StreamLost(stream)]);
        (unrun, aborted)
    });

    let lost = (
        Err(EngineError::Lost),
        Some(EngineError::Lost),
        Some(LinkEnd::Lost),
    );
    assert_eq!((unrun, aborted), (lost.clone(), lost));
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test outside the broker polls on real time"
)]
async fn until(done: impl Fn() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn click() -> ops::Click {
    ops::Click {
        tab_id: tab(),
        target: ElementTarget::new("e1").unwrap(),
        point: None,
    }
}

#[test]
fn requests_past_the_waiting_bound_are_refused_while_cancels_still_go_out() {
    let fake = Fake::new(
        "waiting-bound",
        &json!({
            "replies": [
                {"operation": "settle", "await_cancel": true, "repeat": true},
                {"operation": "sync", "result": null, "repeat": true},
            ],
        }),
    );

    let waiting = run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        let mut waiting = Vec::new();
        let refusal = (0..1_000).find_map(|_| match link.send(settle(), &deadline()) {
            Ok(settling) => {
                waiting.push(settling);
                None
            }
            Err(refusal) => Some(refusal),
        });
        assert_eq!(
            refusal.map(|refusal| (refusal.to_string(), refusal)),
            Some((
                "too many requests are waiting for the browser adapter".into(),
                EngineError::Backpressure
            ))
        );
        assert_eq!(
            link.send(click(), &deadline()).err(),
            Some(EngineError::Unsupported(Operation::Click))
        );
        let count = waiting.len();

        drop(waiting);
        until(|| link.unanswered() == 0).await;
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(engine.close().await, LinkEnd::Closed);
        count
    });

    let sent = sent(&fake.received());
    let count = |name: &str| sent.iter().filter(|(sent, _)| sent == name).count();
    assert_eq!(
        (
            count("request settle"),
            count("cancel"),
            count("request sync")
        ),
        (waiting, waiting, 1)
    );
    assert_eq!(waiting, 256);
}

const QUEUED_BYTES_BOUND: usize = 16 << 20;

fn navigate(url_bytes: usize) -> ops::Navigate {
    ops::Navigate {
        tab_id: tab(),
        url: "x".repeat(url_bytes),
        wait_until: LoadState::Domcontentloaded,
    }
}

fn request_bytes(engine: &Engine, id: i64, call: impl Call) -> usize {
    let remaining = deadline().remaining_ms(engine.clock.now());
    Request {
        id: RequestId::new(id).unwrap(),
        deadline: Some(DeadlineMs::new(i64::try_from(remaining).unwrap()).unwrap()),
        call: call.into_any(),
    }
    .encode()
    .unwrap()
    .len()
}

#[test]
fn the_queue_accepts_one_maximum_upload_but_not_two() -> Result<(), Box<dyn std::error::Error>> {
    let fake = Fake::new(
        "upload-bound",
        &json!({"welcome": {"capabilities": ["core", "uploads"]}, "replies": []}),
    );
    run(async {
        let (engine, driver) = Engine::unstarted(&fake.command()).await?;
        let upload = ops::Upload {
            tab_id: tab(),
            target: ElementTarget::new("e1").ok_or("invalid target")?,
            file: betake_adapter_protocol::types::UploadFile {
                name: "full.bin".to_owned(),
                content: Bytes::from(vec![0; betake_protocol::MAX_FILE_BYTES]),
            },
        };
        let first = engine.link.send(upload.clone(), &deadline())?;
        assert_eq!(
            engine.link.send(upload, &deadline()).err(),
            Some(EngineError::Backpressure)
        );
        drop(driver);
        assert_eq!(first.await, Err(EngineError::Lost));
        Ok(())
    })
}

#[test]
fn a_request_whose_frame_would_pass_the_queued_bytes_bound_is_refused_while_cancels_go_out() {
    let fake = Fake::new(
        "bytes-bound",
        &json!({"replies": [{"operation": "sync", "result": null, "repeat": true}]}),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        let mut queued = Vec::new();
        let refusal = (0..64).find_map(|_| match link.send(navigate(1 << 20), &deadline()) {
            Ok(navigating) => {
                queued.push(navigating);
                None
            }
            Err(refusal) => Some(refusal),
        });
        let taken = |count: i64| -> usize {
            (1..=count)
                .map(|id| request_bytes(&engine, id, navigate(1 << 20)))
                .sum()
        };

        assert_eq!(
            (refusal, queued.len()),
            (Some(EngineError::Backpressure), 15)
        );
        assert!(taken(15) <= QUEUED_BYTES_BOUND && taken(16) > QUEUED_BYTES_BOUND);
        drop(queued);
        until(|| link.unanswered() == 0).await;
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));

        let filler = QUEUED_BYTES_BOUND
            - request_bytes(&engine, 17, navigate(0))
            - request_bytes(&engine, 18, ops::Sync {});
        let filling = link.send(navigate(filler), &deadline()).unwrap();
        let last = link.send(ops::Sync {}, &deadline()).unwrap();
        let past = link.send(ops::Sync {}, &deadline()).err();

        assert_eq!(
            request_bytes(&engine, filling.id().get(), navigate(filler))
                + request_bytes(&engine, last.id().get(), ops::Sync {}),
            QUEUED_BYTES_BOUND
        );
        assert_eq!(past, Some(EngineError::Backpressure));
        drop(filling);
        assert_eq!(last.await, Ok(()));
        until(|| link.unanswered() == 0).await;

        let alone = link.send(navigate(QUEUED_BYTES_BOUND), &deadline()).err();

        assert!(
            matches!(
                alone,
                Some(EngineError::Unsendable(SendError::Encode(
                    EncodeError::MessageTooLarge { limit, .. }
                ))) if limit == QUEUED_BYTES_BOUND
            ),
            "{alone:?}"
        );
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(engine.close().await, LinkEnd::Closed);
    });

    let sent = sent(&fake.received());
    let count = |name: &str| sent.iter().filter(|(sent, _)| sent == name).count();
    assert_eq!(
        (
            count("request navigate"),
            count("cancel"),
            count("request sync")
        ),
        (16, 16, 3)
    );
}

#[test]
fn a_request_for_a_capability_the_welcome_lacks_is_refused_without_a_write() {
    let fake = Fake::new(
        "capability",
        &json!({
            "welcome": {"capabilities": ["core"]},
            "replies": [{"operation": "sync", "result": null}],
        }),
    );

    run(async {
        let engine = Engine::start(&fake.command()).await;
        let link = &engine.link;
        assert!(!link.capabilities().contains(Capability::Input));

        let refusal = link
            .send(
                ops::Click {
                    tab_id: tab(),
                    target: ElementTarget::new("e1").unwrap(),
                    point: None,
                },
                &deadline(),
            )
            .err();

        assert_eq!(refusal, Some(EngineError::Unsupported(Operation::Click)));
        assert_eq!(link.unanswered(), 0);
        assert_eq!(link.send(ops::Sync {}, &deadline()).unwrap().await, Ok(()));
        assert_eq!(engine.close().await, LinkEnd::Closed);
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [("hello", Value::Null), ("request sync", json!(1))]
    );
}

#[test]
fn a_protocol_violation_fails_every_pending_call_as_browser_crashed() {
    let fake = Fake::new(
        "violation",
        &json!({
            "welcome": {"capabilities": ["core"]},
            "replies": [
                {"operation": "settle", "await_cancel": true},
                {
                    "operation": "get_url",
                    "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}],
                    "result": URL,
                },
            ],
        }),
    );
    let command = fake.command_through_shell("echo 'the fake adapter starts' >&2", Path::new("sh"));

    run(async {
        let engine = Engine::start(&command).await;
        let link = &engine.link;
        let settling = link.send(settle(), &deadline()).unwrap();
        let reading = link.send(get_url(), &deadline()).unwrap();

        for failure in [settling.await.err(), reading.await.err()] {
            let Some(EngineError::Violation(broke)) = failure else {
                panic!("{failure:?} is not a protocol violation");
            };
            assert_eq!(broke.to_string(), "the browser adapter broke the protocol");
            assert_eq!(broke.code(), ErrorCode::BrowserCrashed);
        }
        assert_eq!(engine.seen(), []);
        assert_eq!(link.ended(), Some(LinkEnd::BrokeProtocol));
        assert!(matches!(
            link.send(ops::Sync {}, &deadline()).err(),
            Some(EngineError::Violation(_))
        ));
        assert_eq!(engine.driver.await.unwrap(), LinkEnd::BrokeProtocol);
    });

    assert_eq!(
        names(&sent(&fake.received())),
        [
            ("hello", Value::Null),
            ("request settle", json!(1)),
            ("request get_url", json!(2)),
        ]
    );
}

#[test]
fn standard_error_carries_the_violation_and_what_the_adapter_wrote() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_protocol_violation_fails_every_pending_call_as_browser_crashed",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    assert!(stderr.contains("the fake adapter starts\n"), "{stderr}");
    assert!(
        stderr.contains(
            "betake: the browser adapter broke the protocol: invalid_message: \
             the adapter declared no capability of event download_started\n"
        ),
        "{stderr}"
    );
}

#[test]
fn a_violation_ends_the_link_when_standard_error_cannot_be_written() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_close_left_unanswered_past_the_deadline_of_its_open_breaks_the_protocol",
            "--nocapture",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}
