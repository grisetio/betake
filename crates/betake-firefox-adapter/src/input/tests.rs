mod credentials;

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use betake_adapter_protocol::types::{
    AdapterError, Cover, DiagnosticStage, DriverFailure, ErrorCode, ObservationFailed,
    ObservationFailure, PlainFailure, SanitizedCause, Scroll, ScrollDirection, ScrollStop,
};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, FromAdapter, MINORS, Outcome, Ticket, ops,
};
use betake_firefox::launch::{PatchGates, Prefs};
use betake_page::FocusBlock;
use betake_profile_guard::ShutdownPolicy;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::LocalSet;

use super::*;
use crate::channel::ExtensionChannel;
use crate::config::Config;
use crate::extension_wire::{Frame, FrameDecoder, encode_message};
use crate::lifecycle::Browser;
use crate::outbox::Outbox;

const BOX: [f64; 4] = [100.0, 100.0, 50.0, 20.0];
const GUIDANCE: &str = "it may still become ready: wait for the page to change, for example with betake wait --text TEXT, or with betake wait @REF while it is hidden, then try again";

struct Middle;

impl Draws for Middle {
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        (low + high) / 2.0
    }

    fn log_normal(&mut self, median: f64, _spread: f64) -> f64 {
        median
    }

    fn integer(&mut self, low: i64, _high: i64) -> i64 {
        low
    }
}

enum Reply {
    Done(Value),
    Fail(&'static str),
    Later(u64, Box<Reply>),
    Never,
}

fn content(value: Value) -> Reply {
    Reply::Done(json!({ "value": value }))
}

fn viewport() -> Value {
    json!({"clientWidth": 800, "clientHeight": 600, "scrollX": 0, "scrollY": 0, "screenX": 0, "screenY": 0})
}

fn ready() -> Reply {
    content(json!({"ready": true, "box": BOX, "view": viewport()}))
}

fn page(method: &str, params: &Value) -> Reply {
    match (method, params["name"].as_str()) {
        ("input_read", Some("viewport")) => content(viewport()),
        ("input_read", Some("actionable")) => ready(),
        ("input_read", Some("revealRoute")) => content(Value::Null),
        ("input_read", Some("choice")) => content(json!({"checkable": false, "hidden": null})),
        ("input_read", Some("typable")) => content(json!("text")),
        ("input_read", Some("typingFocus")) => content(json!({"focused": true})),
        ("input_read", Some("inputAllowed" | "focused")) => content(json!(true)),
        ("input_read", _) => content(Value::Null),
        ("input_covered", _) => Reply::Done(Value::Null),
        ("input_pointer", _) => Reply::Done(json!([10.0, 20.0])),
        ("input_release", _) => Reply::Done(json!({"released": 1})),
        _ => Reply::Done(json!({})),
    }
}

type Answer = Rc<dyn Fn(&str, &Value) -> Option<Reply>>;
type Log = Rc<RefCell<Vec<(String, Value)>>>;

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn respond(reply: Reply, id: Value, sent: mpsc::UnboundedSender<Vec<u8>>) {
    let mut reply = reply;
    loop {
        match reply {
            Reply::Later(ms, next) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                reply = *next;
            }
            Reply::Never => return,
            Reply::Done(result) => {
                let message = json!({"type": "response", "id": id, "result": result});
                let _ = sent.send(encode_message(&serde_json::to_vec(&message).unwrap()).unwrap());
                return;
            }
            Reply::Fail(class) => {
                let message = json!({"type": "response", "id": id, "error": {"class": class}});
                let _ = sent.send(encode_message(&serde_json::to_vec(&message).unwrap()).unwrap());
                return;
            }
        }
    }
}

async fn serve(peer: UnixStream, answer: Answer, log: Log) {
    let (mut read, mut write) = peer.into_split();
    let (sent, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::task::spawn_local(async move {
        while let Some(bytes) = outgoing.recv().await {
            if write.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let mut decoder = FrameDecoder::default();
    loop {
        let body = loop {
            if let Ok(Some(Frame::Message(body))) = decoder.next_frame() {
                break body;
            }
            if read.read_buf(decoder.buffer_mut()).await.unwrap_or(0) == 0 {
                return;
            }
        };
        let message: Value = serde_json::from_slice(&body).unwrap();
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        let params = message["params"].clone();
        log.borrow_mut().push((method.clone(), params.clone()));
        let reply = answer(&method, &params).unwrap_or_else(|| page(&method, &params));
        tokio::task::spawn_local(respond(reply, message["id"].clone(), sent.clone()));
    }
}

struct Harness {
    adapter: Rc<Adapter>,
    written: Sink,
    broker: BrokerSession,
    cursor: usize,
    log: Log,
    stashed: Vec<FromAdapter>,
}

impl Harness {
    async fn new(answer: impl Fn(&str, &Value) -> Option<Reply> + 'static) -> Self {
        let config = Config {
            data_dir: PathBuf::new(),
            runtime_dir: PathBuf::new(),
            browser_dir: PathBuf::new(),
            addon_paths: Vec::new(),
            disable_addons: true,
            phishing_list: None,
            engine: "firefox-patched".into(),
            release_line: "rapid".into(),
            expected_release: None,
            firefox_prefs: Prefs::new(),
            refuse_nonlocal_connections: false,
            machine_identity: None,
            browser_output: None,
            private_idle_stop: crate::config::DEFAULT_PRIVATE_IDLE_STOP,
            firefox_app_copy_dir: None,
            isolated_test_root: None,
            profile_dir: None,
            profile_authority_path: None,
            channel_parent: None,
            patch_gates: PatchGates::default(),
            launch_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(5),
            shutdown_policy: ShutdownPolicy::default(),
            scripted_browser: Some(PathBuf::from("/no/scripted")),
        };
        let written = Sink::default();
        let outbox = Outbox::start(written.clone()).unwrap();
        let adapter = Adapter::new(config, outbox);
        *adapter.input.borrow_mut() = InputState::with_draws(Box::new(Middle));
        let (ours, peer) = UnixStream::pair().unwrap();
        let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
        if let Browser::Scripted(browser) = &mut *adapter.browser.borrow_mut() {
            browser.channel = Some(Rc::clone(&channel));
        }
        let reader_adapter = Rc::clone(&adapter);
        tokio::task::spawn_local(async move {
            reader
                .run(
                    &channel,
                    |event| {
                        reader_adapter.extension_event(crate::private::BrowserKind::Main, event);
                    },
                    |header, payload| {
                        reader_adapter.extension_binary(
                            crate::private::BrowserKind::Main,
                            &channel,
                            header,
                            payload,
                        );
                    },
                )
                .await;
            reader_adapter.channel_closed(crate::private::BrowserKind::Main, &channel);
        });
        let log = Log::default();
        tokio::task::spawn_local(serve(peer, Rc::new(answer), Rc::clone(&log)));
        {
            let mut tabs = adapter.tabs.borrow_mut();
            tabs.bind(
                crate::private::BrowserKind::Main,
                TabId::new("tab-1"),
                "1".to_owned(),
            );
            tabs.bind(
                crate::private::BrowserKind::Main,
                TabId::new("tab-2"),
                "2".to_owned(),
            );
        }
        let mut harness = Self {
            adapter,
            written,
            broker: BrokerSession::new(MINORS.to_vec()).unwrap(),
            cursor: 0,
            log,
            stashed: Vec::new(),
        };
        harness.transmit();
        assert!(matches!(harness.next().await, FromAdapter::Welcomed(_)));
        assert!(matches!(
            harness.next().await,
            FromAdapter::Event(Event::LaunchConfiguration { .. })
        ));
        harness
    }

    fn transmit(&mut self) {
        let mut bytes = Vec::new();
        while let Some(encoded) = self.broker.poll_transmit() {
            for chunk in encoded.chunks() {
                bytes.extend_from_slice(chunk);
            }
        }
        if !bytes.is_empty() {
            let _ = self.adapter.feed(&bytes);
        }
        self.broker.transmitted();
    }

    fn send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        let ticket = self
            .broker
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap();
        self.transmit();
        ticket
    }

    fn cancel<C: Call>(&mut self, ticket: &Ticket<C>) {
        self.broker.cancel(ticket).unwrap();
        self.transmit();
    }

    async fn next(&mut self) -> FromAdapter {
        loop {
            if let Some(message) = self.broker.poll_message().unwrap() {
                return message;
            }
            let fresh = {
                let bytes = self.written.0.lock().unwrap();
                let fresh = bytes[self.cursor..].to_vec();
                self.cursor = bytes.len();
                fresh
            };
            if fresh.is_empty() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            } else {
                self.broker.extend(&fresh);
            }
        }
    }

    async fn finish<C: Call>(&mut self, ticket: &Ticket<C>) -> (Outcome<C::Output>, Vec<Event>) {
        let mut events = Vec::new();
        let mut stashed = std::mem::take(&mut self.stashed).into_iter();
        loop {
            let message = match stashed.next() {
                Some(message) => message,
                None => self.next().await,
            };
            match message {
                FromAdapter::Event(event) => events.push(event),
                FromAdapter::Completed(completion) => match ticket.claim(completion) {
                    Ok(outcome) => {
                        self.stashed.extend(stashed);
                        return (outcome, events);
                    }
                    Err(other) => self.stashed.push(FromAdapter::Completed(other)),
                },
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => {
                    panic!("unexpected message {other:?}")
                }
            }
        }
    }

    async fn call<C: Call>(&mut self, call: C) -> (Outcome<C::Output>, Vec<Event>) {
        let ticket = self.send(call, 30_000);
        self.finish(&ticket).await
    }

    fn methods(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        self.log
            .borrow()
            .iter()
            .filter(|(sent, _)| sent == method)
            .map(|(_, params)| params.clone())
            .collect()
    }

    fn reads(&self, name: &str) -> usize {
        self.sent("input_read")
            .iter()
            .filter(|params| params["name"] == name)
            .count()
    }

    async fn seen(&self, method: &str) {
        while !self.methods().iter().any(|seen| seen == method) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn seen_read(&self, name: &str) {
        while self.reads(name) == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    fn handled(&self) -> Vec<(String, String)> {
        self.log
            .borrow()
            .iter()
            .map(|(method, params)| {
                (
                    method.clone(),
                    params["tab"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }
}

fn token() -> ElementTarget {
    ElementTarget::new("[0, \"doc-1\", \"el-1\"]").unwrap()
}

fn tab(id: &str) -> TabId {
    TabId::new(id)
}

fn point(x: f64, y: f64) -> ProtocolPoint {
    ProtocolPoint {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn invalid(detail: &str) -> AdapterError {
    AdapterError::DriverFailure(DriverFailure {
        stage: DiagnosticStage::TargetValidation,
        cause: SanitizedCause::InvalidTarget,
        code: ErrorCode::InvalidTarget,
        detail: detail.to_owned(),
    })
}

fn kinds(run: &Value) -> Vec<String> {
    run["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn visible(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, Event::InputVisible { .. }))
        .count()
}

async fn local(test: impl Future<Output = ()>) {
    LocalSet::new().run_until(test).await;
}

#[tokio::test]
async fn a_click_waits_for_readiness_reveals_and_presses_inside_the_target() {
    local(async {
        let polls = Rc::new(Cell::new(0));
        let counted = Rc::clone(&polls);
        let mut harness = Harness::new(move |method, params| {
            (method == "input_read"
                && params["name"] == "actionable"
                && counted.replace(counted.get() + 1) < 2)
                .then(|| content(json!({"ready": false, "state": "enabled"})))
        })
        .await;
        let ticket = harness.send(
            ops::Click {
                tab_id: tab("tab-1"),
                target: token(),
                point: None,
            },
            30_000,
        );
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            events,
            [Event::InputVisible {
                request_id: ticket.id()
            }]
        );
        let methods = harness.methods();
        let activated = methods.iter().position(|method| method == "input_activate");
        assert!(activated.is_some());
        assert_eq!(harness.reads("revealRoute"), 1);
        assert!(harness.reads("actionable") >= 4);
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run["check"]["uncovered"], true);
        assert_eq!(run["frames"], json!([0]));
        let steps = run["steps"].as_array().unwrap();
        let [.., down, up] = steps.as_slice() else {
            panic!("no press in {steps:?}");
        };
        assert_eq!(
            (down["kind"].as_str(), up["kind"].as_str()),
            (Some("down"), Some("up"))
        );
        assert_eq!(
            (down["x"].as_f64(), down["y"].as_f64()),
            (Some(125.0), Some(110.0))
        );
        assert_eq!(down["x"], run["check"]["point"][0]);
    })
    .await;
}

#[tokio::test]
async fn a_target_that_stays_disabled_fails_after_the_grace_with_the_reason() {
    local(async {
        let mut harness = Harness::new(|method, params| {
            (method == "input_read" && params["name"] == "actionable")
                .then(|| content(json!({"ready": false, "state": "enabled"})))
        })
        .await;
        let (outcome, events) = harness
            .call(ops::Click {
                tab_id: tab("tab-1"),
                target: token(),
                point: None,
            })
            .await;
        assert_eq!(
            outcome,
            Err(invalid(&format!("the ref is disabled; {GUIDANCE}")))
        );
        assert!(events.is_empty());
        assert!(harness.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_covered_target_names_what_covers_it_and_gets_no_press() {
    local(async {
        let menu = json!({"$element": "9", "$document": "doc"});
        let found = json!({"by": "cover", "frame": 7, "cover": {
            "role": "menu", "name": null, "target": menu, "controls": [], "opener": null,
            "escapable": true, "passing": false, "scroll": null}});
        let covered = AdapterError::Covered(Box::new(Cover {
            role: "menu".to_owned(),
            name: None,
            target: ElementTarget::new("[7, \"doc\", \"9\"]").unwrap(),
            controls: Vec::new(),
            opener: None,
            escapable: true,
            passing: false,
            scroll: None,
        }));
        for (found, refused) in [
            (found, covered),
            (
                json!({"by": "outside", "frame": 0}),
                invalid(OUTSIDE_VIEW_DETAIL),
            ),
            (
                json!("nothing"),
                invalid("the ref is covered; run look to see what is in the way"),
            ),
        ] {
            let mut harness = Harness::new(move |method, _| {
                (method == "input_covered").then(|| Reply::Done(found.clone()))
            })
            .await;
            let (outcome, events) = harness
                .call(ops::Click {
                    tab_id: tab("tab-1"),
                    target: token(),
                    point: None,
                })
                .await;
            assert_eq!(outcome, Err(refused));
            assert!(events.is_empty());
            assert!(harness.sent("input_run").is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_request_deadline_inside_the_grace_is_reported_as_a_deadline() {
    local(async {
        let mut harness = Harness::new(|method, params| {
            (method == "input_read" && params["name"] == "actionable")
                .then(|| content(json!({"ready": false, "state": "visible"})))
        })
        .await;
        let ticket = harness.send(
            ops::Hover {
                tab_id: tab("tab-1"),
                target: token(),
            },
            400,
        );
        let (outcome, _) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
    })
    .await;
}

#[tokio::test]
async fn input_visible_is_sent_once_and_before_the_result() {
    local(async {
        let distance = Rc::new(Cell::new(1));
        let reached = Rc::clone(&distance);
        let mut harness = Harness::new(move |method, params| {
            if method == "input_run" {
                reached.set(0);
                return None;
            }
            match params["name"].as_str() {
                Some("control") => Some(content(json!({"focused": false}))),
                Some("actionable") if params["args"]["states"] == json!(["editable"]) => {
                    Some(content(json!({"ready": false, "state": "editable"})))
                }
                Some("tabDistance") => Some(content(json!(reached.get()))),
                _ => None,
            }
        })
        .await;
        let ticket = harness.send(
            ops::Press {
                tab_id: tab("tab-1"),
                key: "Enter".into(),
                target: Some(token()),
            },
            30_000,
        );
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            events,
            [Event::InputVisible {
                request_id: ticket.id()
            }]
        );
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["steps"][0]["key"], "Tab");
        assert_eq!(runs[1]["steps"][0]["key"], "Enter");
    })
    .await;
}

#[tokio::test]
async fn two_input_requests_never_interleave_their_steps() {
    local(async {
        let mut harness = Harness::new(|method, _| {
            (method == "input_run").then(|| Reply::Later(30, Box::new(Reply::Done(json!({})))))
        })
        .await;
        let first = harness.send(
            ops::Fill {
                tab_id: tab("tab-1"),
                text: "one".into(),
                target: token(),
            },
            30_000,
        );
        let second = harness.send(
            ops::Fill {
                tab_id: tab("tab-2"),
                text: "two".into(),
                target: token(),
            },
            30_000,
        );
        assert_eq!(harness.finish(&first).await.0, Ok(None));
        assert_eq!(harness.finish(&second).await.0, Ok(None));
        let steps: Vec<(String, String)> = harness
            .log
            .borrow()
            .iter()
            .filter(|(method, params)| {
                matches!(method.as_str(), "input_run" | "input_activate")
                    || params["name"] == "typingFocus"
            })
            .map(|(method, params)| {
                let name = params["name"].as_str().unwrap_or(method).to_owned();
                (params["tab"].as_str().unwrap().to_owned(), name)
            })
            .collect();
        for handle in ["1", "2"] {
            let mine: Vec<usize> = steps
                .iter()
                .enumerate()
                .filter(|(_, (tab, name))| tab == handle && name != "input_activate")
                .map(|(index, _)| index)
                .collect();
            assert_eq!(mine.len(), 3, "{steps:?}");
            assert!(
                steps[mine[0]..=mine[2]]
                    .iter()
                    .all(|(tab, _)| tab == handle),
                "the press, focus check and keys of tab {handle} were interleaved: {steps:?}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_held_drag_reports_its_point_and_a_failed_step_lets_go() {
    local(async {
        let failing = Rc::new(Cell::new(false));
        let fails = Rc::clone(&failing);
        let mut harness = Harness::new(move |method, _| {
            (method == "input_run" && fails.get()).then_some(Reply::Fail("target_moved"))
        })
        .await;
        let ticket = harness.send(
            ops::DragAt {
                tab_id: tab("tab-1"),
                start: point(10.0, 10.0),
                end: point(200.0, 50.0),
                scroll: point(0.0, 0.0),
                hold: true,
            },
            30_000,
        );
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            events,
            [
                Event::InputVisible {
                    request_id: ticket.id()
                },
                Event::PointerHeld {
                    tab_id: tab("tab-1"),
                    point: Some(point(200.0, 50.0)),
                },
            ]
        );
        let run = &harness.sent("input_run")[0];
        assert_eq!(run["hold"], true);
        assert_ne!(kinds(run).last().map(String::as_str), Some("up"));

        failing.set(true);
        let (outcome, events) = harness
            .call(ops::DragHeld {
                tab_id: tab("tab-1"),
                end: point(300.0, 60.0),
                scroll: None,
                hold: true,
            })
            .await;
        assert_eq!(
            outcome,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::StaleRef,
                detail: "the element moved before the input started; run look again".into(),
            }))
        );
        assert_eq!(
            events[1..],
            [Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: None,
            }]
        );
        let methods = harness.methods();
        let last_run = methods
            .iter()
            .rposition(|method| method == "input_run")
            .unwrap();
        assert!(methods[last_run..].contains(&"input_pointer".to_owned()));
        assert!(methods[last_run..].contains(&"input_release".to_owned()));
        let (outcome, _) = harness
            .call(ops::ReleaseDrag {
                tab_id: tab("tab-1"),
                watch: None,
            })
            .await;
        assert_eq!(
            outcome,
            Err(invalid("no drag holds the button; drag --hold starts one"))
        );
    })
    .await;
}

#[tokio::test]
async fn a_drag_held_then_released_lets_go_where_it_stopped() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        let (outcome, _) = harness
            .call(ops::DragAt {
                tab_id: tab("tab-1"),
                start: point(10.0, 10.0),
                end: point(200.0, 50.0),
                scroll: point(0.0, 0.0),
                hold: true,
            })
            .await;
        assert_eq!(outcome, Ok(()));
        let (outcome, events) = harness
            .call(ops::DragHeld {
                tab_id: tab("tab-1"),
                end: point(900.0, 50.0),
                scroll: None,
                hold: true,
            })
            .await;
        assert_eq!(outcome, Err(invalid("the drag would leave the viewport")));
        assert!(events.is_empty());
        let (outcome, events) = harness
            .call(ops::ReleaseDrag {
                tab_id: tab("tab-1"),
                watch: None,
            })
            .await;
        assert_eq!(outcome, Ok(None));
        assert_eq!(
            events[1..],
            [Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: None,
            }]
        );
        let release = harness.sent("input_run").pop().unwrap();
        assert_eq!(kinds(&release), ["up"]);
        assert_eq!(release["steps"][0]["x"].as_f64(), Some(200.0));
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_held_drag_lets_go_and_recovers_the_pointer() {
    local(async {
        let mut harness =
            Harness::new(|method, _| (method == "input_run").then_some(Reply::Never)).await;
        let ticket = harness.send(
            ops::DragAt {
                tab_id: tab("tab-1"),
                start: point(10.0, 10.0),
                end: point(200.0, 50.0),
                scroll: point(0.0, 0.0),
                hold: true,
            },
            30_000,
        );
        harness.seen("input_run").await;
        harness.cancel(&ticket);
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert_eq!(visible(&events), 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::PointerHeld { .. }))
        );
        let methods = harness.methods();
        let run = methods
            .iter()
            .position(|method| method == "input_run")
            .unwrap();
        assert_eq!(methods[run + 1..], ["input_pointer", "input_release"]);
        assert_eq!(
            harness
                .adapter
                .input
                .borrow()
                .known
                .pointers
                .get(&tab("tab-1")),
            Some(&Point::new(10.0, 20.0))
        );
    })
    .await;
}

#[tokio::test]
async fn a_deadline_during_input_recovers_the_pointer() {
    local(async {
        let mut harness =
            Harness::new(|method, _| (method == "input_run").then_some(Reply::Never)).await;
        let ticket = harness.send(
            ops::Press {
                tab_id: tab("tab-1"),
                key: "Enter".into(),
                target: None,
            },
            800,
        );
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
        assert_eq!(visible(&events), 1);
        assert_eq!(harness.methods(), ["input_run", "input_pointer"]);
    })
    .await;
}

#[tokio::test]
async fn a_plan_longer_than_the_budget_is_refused_before_sending() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        let ticket = harness.send(
            ops::ClickAt {
                tab_id: tab("tab-1"),
                point: point(400.0, 300.0),
                scroll: point(0.0, 0.0),
                watch: None,
            },
            300,
        );
        let (outcome, _) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
        assert!(harness.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn click_at_refuses_a_page_that_scrolled_or_a_point_outside_the_look() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        let (outcome, _) = harness
            .call(ops::ClickAt {
                tab_id: tab("tab-1"),
                point: point(10.0, 10.0),
                scroll: point(0.0, 40.0),
                watch: None,
            })
            .await;
        assert_eq!(
            outcome,
            Err(invalid("the page scrolled since look; run look again"))
        );
        let (outcome, _) = harness
            .call(ops::ClickAt {
                tab_id: tab("tab-1"),
                point: point(800.0, 10.0),
                scroll: point(0.0, 0.0),
                watch: None,
            })
            .await;
        assert_eq!(outcome, Err(invalid("the point is outside the look image")));
        let (outcome, events) = harness
            .call(ops::ClickAt {
                tab_id: tab("tab-1"),
                point: point(400.0, 300.0),
                scroll: point(0.0, 0.0),
                watch: None,
            })
            .await;
        assert_eq!(outcome, Ok(None));
        assert_eq!(visible(&events), 1);
        let run = &harness.sent("input_run")[0];
        assert_eq!(kinds(run).first().map(String::as_str), Some("move"));
        assert_eq!(kinds(run)[kinds(run).len() - 2..], ["down", "up"]);
    })
    .await;
}

fn scroll_down(target: Option<ElementTarget>) -> ops::Scroll {
    ops::Scroll {
        tab_id: tab("tab-1"),
        direction: ScrollDirection::Down,
        pixels: 300,
        target,
    }
}

fn wheel() -> Value {
    json!({"point": [400.0, 300.0], "still": true, "same": true})
}

fn document_route() -> Reply {
    content(json!({"token": "scroller-1", "wheel": wheel(), "document": true}))
}

fn page_changed() -> AdapterError {
    AdapterError::ObservationFailed(ObservationFailed {
        failure: ObservationFailure::AccessibilityCapture,
    })
}

#[tokio::test]
async fn a_page_scroll_wheels_until_the_distance_or_the_edge() {
    local(async {
        let position = Rc::new(Cell::new(0.0_f64));
        let limit = Rc::new(Cell::new(2000.0_f64));
        let (at, edge) = (Rc::clone(&position), Rc::clone(&limit));
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                let moved: f64 = params["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|step| step["dy"].as_f64())
                    .sum();
                at.set((at.get() + moved).min(edge.get()));
                None
            }
            "input_read" => match params["name"].as_str() {
                Some("pageScrollRoute") => Some(document_route()),
                Some("scrollerState") => Some(content(json!([at.get(), edge.get(), 600.0]))),
                _ => None,
            },
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(None)).await;
        assert_eq!(
            outcome,
            Ok(Some(Scroll {
                moved: 300,
                stop: None
            }))
        );
        assert_eq!(visible(&events), 1);
        let wheeled: Vec<String> = harness.sent("input_run").iter().flat_map(kinds).collect();
        assert!(wheeled.iter().all(|kind| kind == "wheel"));
        limit.set(400.0);
        let (outcome, _) = harness.call(scroll_down(None)).await;
        assert_eq!(
            outcome,
            Ok(Some(Scroll {
                moved: 100,
                stop: Some(ScrollStop::Edge)
            }))
        );
    })
    .await;
}

#[tokio::test]
async fn a_page_scroll_enters_the_frame_that_takes_the_wheel_and_skips_one_that_cannot_move() {
    local(async {
        let position = Rc::new(Cell::new(0.0_f64));
        let at = Rc::clone(&position);
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                at.set(at.get() + 300.0);
                None
            }
            "input_read" => match (params["name"].as_str(), params["frame"].as_i64()) {
                (Some("pageScrollRoute"), Some(0)) => {
                    let frame = if params["args"]["passed"] == json!([]) {
                        5
                    } else {
                        7
                    };
                    Some(content(
                        json!({"frame": frame, "within": [0.0, 0.0, 800.0, 600.0]}),
                    ))
                }
                (Some("pageScrollRoute"), Some(5)) => Some(content(Value::Null)),
                (Some("pageScrollRoute"), Some(7)) => {
                    assert_eq!(params["args"]["within"], json!([0.0, 0.0, 800.0, 600.0]));
                    Some(content(
                        json!({"token": "pane", "wheel": wheel(), "document": false}),
                    ))
                }
                (Some("scrollerState"), Some(7)) => Some(content(json!([at.get(), 2000.0, 600.0]))),
                _ => None,
            },
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(None)).await;
        assert_eq!(
            outcome,
            Ok(Some(Scroll {
                moved: 300,
                stop: None
            }))
        );
        assert_eq!(visible(&events), 1);
        assert_eq!(harness.reads("pageScrollRoute"), 4);
    })
    .await;
}

#[tokio::test]
async fn a_page_scroll_looks_again_while_the_page_is_replaced_before_any_input() {
    local(async {
        let reads = Rc::new(Cell::new(0));
        let position = Rc::new(Cell::new(0.0_f64));
        let (read, at) = (Rc::clone(&reads), Rc::clone(&position));
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                at.set(at.get() + 300.0);
                None
            }
            "input_read" => match params["name"].as_str() {
                Some("pageScrollRoute") => {
                    read.set(read.get() + 1);
                    Some(match read.get() {
                        1 => Reply::Fail("document_gone"),
                        2 => Reply::Done(json!({"stale": true})),
                        _ => document_route(),
                    })
                }
                Some("scrollerState") => Some(content(json!([at.get(), 2000.0, 600.0]))),
                _ => None,
            },
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(None)).await;
        assert_eq!(
            outcome,
            Ok(Some(Scroll {
                moved: 300,
                stop: None
            }))
        );
        assert_eq!(visible(&events), 1);
        assert_eq!(reads.get(), 3);
    })
    .await;
}

#[tokio::test]
async fn a_page_scroll_that_sends_no_wheel_says_so_without_visible_input() {
    local(async {
        let mut unread = Harness::new(|_, params| {
            (params["name"] == "pageScrollRoute").then_some(Reply::Fail("document_gone"))
        })
        .await;
        let (outcome, events) = unread.call(scroll_down(None)).await;
        assert_eq!(outcome, Err(page_changed()));
        assert_eq!(visible(&events), 0);
        assert!(unread.sent("input_run").is_empty());

        let mut unrouted = Harness::new(|_, _| None).await;
        let (outcome, events) = unrouted.call(scroll_down(None)).await;
        assert_eq!(
            outcome,
            Err(invalid(
                "no visible point of the page takes the wheel; scroll a ref instead"
            ))
        );
        assert_eq!(visible(&events), 0);
        assert!(unrouted.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_page_replaced_before_first_scroller_state_retries_without_visible_input() {
    local(async {
        let states = Rc::new(Cell::new(0));
        let read = Rc::clone(&states);
        let mut harness = Harness::new(move |_, params| match params["name"].as_str() {
            Some("pageScrollRoute") => Some(document_route()),
            Some("scrollerState") => {
                read.set(read.get() + 1);
                Some(match read.get() {
                    1 => Reply::Done(json!({"stale": true})),
                    2 => content(json!([0.0, 2000.0, 600.0])),
                    _ => content(json!([240.0, 2000.0, 600.0])),
                })
            }
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(None)).await;
        assert!(outcome.is_ok(), "unexpected error: {outcome:?}");
        assert_eq!(visible(&events), 1);
        assert_eq!(harness.reads("pageScrollRoute"), 2);

        let mut persistent = Harness::new(move |_, params| match params["name"].as_str() {
            Some("pageScrollRoute") => Some(document_route()),
            Some("scrollerState") => Some(Reply::Done(json!({"stale": true}))),
            _ => None,
        })
        .await;
        let (outcome, events) = persistent.call(scroll_down(None)).await;
        assert_eq!(outcome, Err(page_changed()));
        assert_eq!(visible(&events), 0);
        assert!(persistent.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn child_frame_routing_forwards_open_points_and_clears_occluded_pointer() {
    local(async {
        let saw_child_null_pointer = Rc::new(Cell::new(false));
        let saw_child_open = Rc::new(Cell::new(false));
        let ptr_flag = Rc::clone(&saw_child_null_pointer);
        let open_flag = Rc::clone(&saw_child_open);
        let states = Rc::new(Cell::new(0));
        let read = Rc::clone(&states);
        let mut harness = Harness::new(move |_, params| match params["name"].as_str() {
            Some("pageScrollRoute") => {
                if params["frame"] == 0 {
                    Some(content(json!({
                        "frame": 2,
                        "within": [0.0, 0.0, 1000.0, 800.0],
                        "open": [[500.0, 200.0]],
                        "pointerOk": false,
                    })))
                } else {
                    if params["args"]["pointer"].is_null() {
                        ptr_flag.set(true);
                    }
                    if params["args"]["open"] == json!([[500.0, 200.0]]) {
                        open_flag.set(true);
                    }
                    Some(content(json!({
                        "token": 1,
                        "document": true,
                        "wheel": {"point": [500.0, 200.0], "still": false, "same": false},
                    })))
                }
            }
            Some("scrollerState") => {
                read.set(read.get() + 1);
                Some(if read.get() == 1 {
                    content(json!([0.0, 2000.0, 600.0]))
                } else {
                    content(json!([240.0, 2000.0, 600.0]))
                })
            }
            _ => None,
        })
        .await;
        let (outcome, _) = harness.call(scroll_down(None)).await;
        assert!(outcome.is_ok(), "unexpected error: {outcome:?}");
        assert!(saw_child_null_pointer.get());
        assert!(saw_child_open.get());
    })
    .await;
}

#[tokio::test]
async fn a_page_replaced_after_the_wheel_is_not_scrolled_again() {
    local(async {
        let states = Rc::new(Cell::new(0));
        let read = Rc::clone(&states);
        let mut harness = Harness::new(move |_, params| match params["name"].as_str() {
            Some("pageScrollRoute") => Some(document_route()),
            Some("scrollerState") => {
                read.set(read.get() + 1);
                Some(if read.get() == 1 {
                    content(json!([0.0, 2000.0, 600.0]))
                } else {
                    Reply::Done(json!({"stale": true}))
                })
            }
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(None)).await;
        assert_eq!(outcome, Err(page_changed()));
        assert_eq!(visible(&events), 1);
        assert_eq!(harness.sent("input_run").len(), 1);
        assert_eq!(harness.reads("pageScrollRoute"), 1);
    })
    .await;
}

#[tokio::test]
async fn a_ref_whose_document_is_gone_is_stale() {
    local(async {
        let mut harness = Harness::new(|_, params| {
            (params["name"] == "actionable").then_some(Reply::Fail("document_gone"))
        })
        .await;
        let (outcome, events) = harness.call(scroll_down(Some(token()))).await;
        assert_eq!(
            outcome,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::StaleRef,
                detail: "element is detached".into(),
            }))
        );
        assert_eq!(visible(&events), 0);
    })
    .await;
}

#[tokio::test]
async fn fill_copies_selects_and_pastes_into_the_field_that_took_focus() {
    local(async {
        let mut harness = Harness::new(|method, params| match (method, params["name"].as_str()) {
            ("input_run", _) if params["noteFocus"] == 0 => {
                Some(Reply::Done(json!({"focusBefore": {"$element": "el-0"}})))
            }
            ("input_read", Some("typingFocus")) => {
                assert_eq!(params["args"]["standIn"]["kind"], "text");
                Some(content(json!({
                    "focused": true,
                    "replacement": {"$element": "el-2", "$document": "doc-1"},
                })))
            }
            _ => None,
        })
        .await;
        let (outcome, events) = harness
            .call(ops::Fill {
                tab_id: tab("tab-1"),
                text: "hello".into(),
                target: token(),
            })
            .await;
        assert_eq!(
            outcome,
            Ok(Some(
                ElementTarget::new("[0, \"doc-1\", \"el-2\"]").unwrap()
            ))
        );
        assert_eq!(visible(&events), 1);
        let runs = harness.sent("input_run");
        let keys = &runs[1];
        assert_eq!(keys["focus"]["target"]["$element"], "el-2");
        let kinds = kinds(keys);
        assert_eq!(kinds.first().map(String::as_str), Some("copy"));
        assert_eq!(kinds.last().map(String::as_str), Some("clear"));
        assert_eq!(keys["steps"][0]["text"], "hello");
    })
    .await;
}

#[tokio::test]
async fn focused_editor_fill_is_one_targeted_edit_without_scrolling_keys_or_clipboard() {
    local(async {
        let mut harness = Harness::new(|method, params| match (method, params["name"].as_str()) {
            ("input_read", Some("typable")) => Some(content(json!("editor"))),
            ("input_read", Some("editorFocused")) => Some(content(json!(true))),
            ("input_run", _) => Some(Reply::Done(json!({"edited": true}))),
            _ => None,
        })
        .await;
        let text = "One\n\nTwo 📝\n".repeat(200);
        let (outcome, events) = harness
            .call(ops::Fill {
                tab_id: tab("tab-1"),
                text: text.clone(),
                target: token(),
            })
            .await;
        assert_eq!(outcome, Ok(None));
        assert_eq!(visible(&events), 1);
        assert_eq!(harness.reads("revealRoute"), 0);
        assert_eq!(harness.reads("actionable"), 1);
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["focus"]["target"]["$element"], "el-1");
        assert_eq!(kinds(&runs[0]), ["replaceEditor"]);
        assert_eq!(runs[0]["steps"][0]["text"], text);
    })
    .await;
}

#[tokio::test]
async fn a_refused_editor_edit_is_not_retried_as_keys_or_reported_as_success() {
    local(async {
        let mut harness = Harness::new(|method, params| match (method, params["name"].as_str()) {
            ("input_read", Some("typable")) => Some(content(json!("editor"))),
            ("input_read", Some("editorFocused")) => Some(content(json!(false))),
            ("input_run", _) if params["noteFocus"] == 0 => {
                Some(Reply::Done(json!({"focusBefore": {"$element": "el-0"}})))
            }
            ("input_read", Some("typingFocus")) => Some(content(json!({
                "focused": true,
                "replacement": {"$element": "el-2", "$document": "doc-1"},
            }))),
            ("input_run", _) => Some(Reply::Done(json!({"edited": false}))),
            _ => None,
        })
        .await;
        let (outcome, events) = harness
            .call(ops::Fill {
                tab_id: tab("tab-1"),
                text: "One\nTwo".into(),
                target: token(),
            })
            .await;
        assert_eq!(
            outcome,
            Err(invalid(
                "the editor lost focus or refused the edit; run look again"
            ))
        );
        assert_eq!(visible(&events), 1);
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1]["focus"]["target"]["$element"], "el-2");
        assert_eq!(kinds(&runs[1]), ["replaceEditor"]);
    })
    .await;
}

#[tokio::test]
async fn press_refuses_a_browser_chord_and_an_unknown_key_before_any_input() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        for (key, detail) in [
            (
                "F5",
                "F5 is not an editing or caret key; the browser would handle it, not the page",
            ),
            ("Hyper", "unknown key: Hyper"),
            ("", "the key is empty"),
        ] {
            let (outcome, events) = harness
                .call(ops::Press {
                    tab_id: tab("tab-1"),
                    key: key.into(),
                    target: None,
                })
                .await;
            assert_eq!(outcome, Err(invalid(detail)));
            assert!(events.is_empty());
        }
        assert!(harness.methods().is_empty());
    })
    .await;
}

#[tokio::test]
async fn select_opens_the_dropdown_and_arrows_to_the_option() {
    local(async {
        let active = Rc::new(Cell::new(None::<i64>));
        let chosen = Rc::new(Cell::new(0_i64));
        let (highlight, selected) = (Rc::clone(&active), Rc::clone(&chosen));
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                for step in params["steps"].as_array().unwrap() {
                    if step["kind"] != "keydown" {
                        continue;
                    }
                    match step["key"].as_str() {
                        Some("ArrowDown") => {
                            highlight.set(Some(highlight.get().map_or(0, |at| at + 1)));
                        }
                        Some("Enter") => selected.set(highlight.get().unwrap_or(0)),
                        _ => {}
                    }
                }
                None
            }
            "input_dropdown" => Some(Reply::Done(
                json!({"open": highlight.get().is_some(), "active": highlight.get()}),
            )),
            "input_read" => match params["name"].as_str() {
                Some("option") => Some(content(json!({
                    "select": true,
                    "index": 2,
                    "selectedIndex": selected.get(),
                    "choices": [
                        {"index": 0, "label": "Apple"},
                        {"index": 1, "label": "Apricot"},
                        {"index": 2, "label": "Avocado"},
                    ],
                }))),
                Some("tabDistance") => Some(content(json!(0))),
                _ => None,
            },
            _ => None,
        })
        .await;
        let (outcome, events) = harness
            .call(ops::Select {
                tab_id: tab("tab-1"),
                value: "Avocado".into(),
                target: token(),
            })
            .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(visible(&events), 1);
        assert_eq!(chosen.get(), 2);
        let runs = harness.sent("input_run");
        assert_eq!(runs.first().unwrap()["dropdown"], false);
        assert!(runs[1..].iter().all(|run| run["dropdown"] == true));
    })
    .await;
}

fn unfocused(name: &str, params: &Value) -> Option<Reply> {
    match name {
        "control" => Some(content(
            json!({"focused": false, "documentFocused": true, "label": null}),
        )),
        "actionable" if params["args"]["states"] == json!(["editable"]) => {
            Some(content(json!({"ready": false})))
        }
        _ => None,
    }
}

fn press_enter() -> ops::Press {
    ops::Press {
        tab_id: tab("tab-1"),
        key: "Enter".into(),
        target: Some(token()),
    }
}

#[tokio::test]
async fn press_focuses_a_control_that_tab_cannot_reach_and_keys_the_element_that_took_focus() {
    local(async {
        let mut harness = Harness::new(|method, params| match params["name"].as_str() {
            Some("takeFocus") => Some(content(
                json!({"holder": {"$element": "el-9", "$document": "doc-1"}}),
            )),
            Some(name) if method == "input_read" => unfocused(name, params),
            _ => None,
        })
        .await;
        let (outcome, events) = harness.call(press_enter()).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(visible(&events), 1);
        let taken: Vec<Value> = harness
            .sent("input_read")
            .into_iter()
            .filter(|read| read["name"] == "takeFocus")
            .collect();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0]["args"]["around"], true);
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["focus"]["target"]["$element"], "el-9");
    })
    .await;
}

#[tokio::test]
async fn a_tab_that_gets_no_closer_gives_way_to_focusing_the_control() {
    local(async {
        let mut harness = Harness::new(|method, params| match params["name"].as_str() {
            Some("tabDistance") => Some(content(json!(5))),
            Some("takeFocus") => Some(content(
                json!({"holder": {"$element": "el-1", "$document": "doc-1"}}),
            )),
            Some(name) if method == "input_read" => unfocused(name, params),
            _ => None,
        })
        .await;
        assert_eq!(harness.call(press_enter()).await.0, Ok(()));
        let runs = harness.sent("input_run");
        assert_eq!(runs.len(), 2, "one Tab, then the key");
        assert_eq!(harness.reads("takeFocus"), 1);
    })
    .await;
}

#[tokio::test]
async fn a_control_that_refuses_focus_gets_no_key_and_names_the_cause() {
    local(async {
        for (reply, block) in [
            (json!({"blocked": "disabled"}), FocusBlock::Disabled),
            (json!({"blocked": "hidden"}), FocusBlock::Hidden),
            (json!({"blocked": "dialog"}), FocusBlock::Dialog),
            (json!({"blocked": "inert"}), FocusBlock::Inert),
            (json!({"blocked": "unfocusable"}), FocusBlock::Unfocusable),
            (
                json!({"blocked": "taken", "by": "input"}),
                FocusBlock::Taken { by: "input".into() },
            ),
        ] {
            let mut harness = Harness::new(move |method, params| match params["name"].as_str() {
                Some("takeFocus") => Some(content(reply.clone())),
                Some(name) if method == "input_read" => unfocused(name, params),
                _ => None,
            })
            .await;
            let (outcome, _) = harness.call(press_enter()).await;
            assert_eq!(outcome, Err(invalid(&block.to_string())));
            assert_eq!(harness.sent("input_run"), Vec::<Value>::new());
        }
    })
    .await;
}

const SIZES: [&str; 5] = ["Choose", "Small", "Medium", "Large", "Huge"];

struct Dropdown {
    labels: Vec<&'static str>,
    selected: i64,
    open: Option<i64>,
    openings: usize,
}

impl Dropdown {
    fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            labels: SIZES.to_vec(),
            selected: 0,
            open: None,
            openings: 0,
        }))
    }

    fn option(&self, value: &Value) -> Reply {
        let index = self.labels.iter().position(|label| value == label);
        let choices: Vec<Value> = (0_i64..)
            .zip(&self.labels)
            .map(|(index, label)| json!({"index": index, "label": label}))
            .collect();
        content(json!({
            "select": true,
            "index": index,
            "selectedIndex": self.selected,
            "choices": choices,
        }))
    }

    fn keys(&mut self, run: &Value) -> Option<Reply> {
        for step in run["steps"].as_array().unwrap() {
            if step["kind"] != "keydown" {
                continue;
            }
            match (step["key"].as_str(), self.open) {
                (Some("ArrowDown" | "ArrowUp"), None) => {
                    self.open = Some(self.selected);
                    self.openings += 1;
                }
                (Some("ArrowDown"), Some(at)) => self.open = Some(at + 1),
                (Some("ArrowUp"), Some(at)) => self.open = Some(at - 1),
                (Some("Enter"), Some(at)) => {
                    if run["highlight"] != at {
                        return Some(Reply::Fail("highlight_moved"));
                    }
                    self.selected = at;
                    self.open = None;
                }
                _ => {}
            }
        }
        None
    }
}

async fn choose_large(
    dropdown: &Rc<RefCell<Dropdown>>,
    meddle: impl Fn(&mut Dropdown, &str, &Value) -> Option<Reply> + 'static,
) -> Outcome<()> {
    let page = Rc::clone(dropdown);
    let mut harness = Harness::new(move |method, params| {
        let mut page = page.borrow_mut();
        let name = params["name"].as_str().unwrap_or(method);
        if let Some(reply) = meddle(&mut page, name, params) {
            return Some(reply);
        }
        match name {
            "input_run" => page.keys(params),
            "input_dropdown" => Some(Reply::Done(
                json!({"open": page.open.is_some(), "active": page.open}),
            )),
            "option" => Some(page.option(&params["args"]["value"])),
            "tabDistance" => Some(content(json!(0))),
            _ => None,
        }
    })
    .await;
    harness
        .call(ops::Select {
            tab_id: tab("tab-1"),
            value: "Large".into(),
            target: token(),
        })
        .await
        .0
}

#[tokio::test]
async fn select_finds_the_named_option_again_after_focus_changes_the_list() {
    local(async {
        let dropdown = Dropdown::new();
        let outcome = choose_large(&dropdown, |page, name, _| {
            if name == "tabDistance" && page.labels.len() == SIZES.len() {
                page.labels.remove(0);
            }
            None
        })
        .await;
        assert_eq!(outcome, Ok(()));
        let page = dropdown.borrow();
        assert_eq!(
            page.labels[usize::try_from(page.selected).unwrap()],
            "Large"
        );
    })
    .await;
}

#[tokio::test]
async fn select_steers_again_when_the_page_moves_the_highlight_before_enter() {
    local(async {
        let dropdown = Dropdown::new();
        let moves = Cell::new(2);
        let outcome = choose_large(&dropdown, move |page, name, params| {
            if name == "input_run" && params["dropdown"] == true && moves.get() > 0 {
                moves.set(moves.get() - 1);
                page.open = Some(page.selected);
                return Some(Reply::Fail("highlight_moved"));
            }
            None
        })
        .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(dropdown.borrow().selected, 3);
        assert_eq!(dropdown.borrow().openings, 1);
    })
    .await;
}

#[tokio::test]
async fn select_opens_the_dropdown_again_when_the_page_closed_it() {
    local(async {
        let dropdown = Dropdown::new();
        let closed = Cell::new(false);
        let outcome = choose_large(&dropdown, move |page, name, params| {
            if name == "input_run" && params["dropdown"] == true && !closed.replace(true) {
                page.open = None;
                return Some(Reply::Fail("dropdown_closed"));
            }
            None
        })
        .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(dropdown.borrow().selected, 3);
        assert_eq!(dropdown.borrow().openings, 2);
    })
    .await;
}

#[tokio::test]
async fn a_select_whose_highlight_never_holds_ends_without_a_choice() {
    local(async {
        let dropdown = Dropdown::new();
        let outcome = choose_large(&dropdown, |page, name, params| {
            let entering = params["highlight"].is_i64();
            (name == "input_run" && entering).then(|| {
                page.open = Some(page.selected);
                Reply::Fail("highlight_moved")
            })
        })
        .await;
        assert_eq!(
            outcome,
            Err(invalid(super::details::DROPDOWN_RESTLESS_DETAIL))
        );
        assert_eq!(dropdown.borrow().selected, 0);
    })
    .await;
}

#[tokio::test]
async fn a_select_the_page_sets_back_says_the_option_was_chosen() {
    local(async {
        let dropdown = Dropdown::new();
        let outcome = choose_large(&dropdown, |page, name, _| {
            if name == "option" && page.open.is_none() {
                page.selected = 0;
            }
            None
        })
        .await;
        assert_eq!(outcome, Err(invalid(super::details::RESET_CHOICE_DETAIL)));
    })
    .await;
}

#[tokio::test]
async fn a_select_the_page_replaces_on_its_change_was_chosen() {
    local(async {
        let dropdown = Dropdown::new();
        let outcome = choose_large(&dropdown, |page, name, _| {
            (name == "option" && page.selected == 3).then(|| Reply::Done(json!({"stale": true})))
        })
        .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(dropdown.borrow().selected, 3);
    })
    .await;
}

#[tokio::test]
async fn check_waits_for_a_box_that_shows_its_state_late() {
    local(async {
        let pressed = Rc::new(Cell::new(false));
        let reads = Cell::new(0);
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                pressed.set(true);
                None
            }
            "input_read" if params["name"] == "choice" => {
                if pressed.get() {
                    reads.set(reads.get() + 1);
                }
                Some(content(
                    json!({"checkable": true, "checked": reads.get() > 3, "hidden": null}),
                ))
            }
            _ => None,
        })
        .await;
        let (outcome, _) = harness
            .call(ops::Check {
                tab_id: tab("tab-1"),
                target: token(),
            })
            .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(harness.sent("input_run").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn check_presses_an_unchecked_box_and_confirms_the_change() {
    local(async {
        let checked = Rc::new(Cell::new(false));
        let changes = Rc::new(Cell::new(true));
        let (state, flips) = (Rc::clone(&checked), Rc::clone(&changes));
        let mut harness = Harness::new(move |method, params| match method {
            "input_run" => {
                if flips.get() {
                    state.set(true);
                }
                None
            }
            "input_read" if params["name"] == "choice" => Some(content(
                json!({"checkable": true, "checked": state.get(), "hidden": null}),
            )),
            _ => None,
        })
        .await;
        let check = || ops::Check {
            tab_id: tab("tab-1"),
            target: token(),
        };
        assert_eq!(harness.call(check()).await.0, Ok(()));
        assert_eq!(harness.call(check()).await.0, Ok(()));
        assert_eq!(harness.sent("input_run").len(), 1);
        changes.set(false);
        let (outcome, _) = harness
            .call(ops::Uncheck {
                tab_id: tab("tab-1"),
                target: token(),
            })
            .await;
        assert_eq!(outcome, Err(invalid("the choice did not change")));
    })
    .await;
}

#[tokio::test]
async fn closing_a_tab_lets_go_of_its_held_pointer_first() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        let (outcome, _) = harness
            .call(ops::DragAt {
                tab_id: tab("tab-1"),
                start: point(10.0, 10.0),
                end: point(200.0, 50.0),
                scroll: point(0.0, 0.0),
                hold: true,
            })
            .await;
        assert_eq!(outcome, Ok(()));
        let (outcome, events) = harness
            .call(ops::CloseTab {
                tab_id: tab("tab-1"),
            })
            .await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            events,
            [Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: None,
            }]
        );
        let methods = harness.methods();
        let released = methods.iter().position(|method| method == "input_release");
        let closed = methods.iter().position(|method| method == "close_tab");
        assert!(released.is_some() && released < closed, "{methods:?}");
    })
    .await;
}

#[tokio::test]
async fn the_challenge_checkbox_in_a_frame_is_clicked_there() {
    local(async {
        let found = Rc::new(Cell::new(true));
        let shows = Rc::clone(&found);
        let mut harness = Harness::new(move |method, params| match method {
            "input_frames" => Some(Reply::Done(if shows.get() {
                json!([
                    {"frameId": 0, "result": {"value": null}},
                    {"frameId": 7, "result": {"value": {"box": [20, 30, 24, 24]}}},
                ])
            } else {
                json!([])
            })),
            "input_read" if params["name"] == "widgets" => Some(content(json!([]))),
            _ => None,
        })
        .await;
        let (outcome, events) = harness
            .call(ops::ClickChallengeCheckbox {
                tab_id: tab("tab-1"),
            })
            .await;
        assert_eq!(outcome, Ok(true));
        assert!(events.is_empty());
        assert_eq!(harness.sent("input_run")[0]["frames"], json!([7]));
        found.set(false);
        let (outcome, _) = harness
            .call(ops::ClickChallengeCheckbox {
                tab_id: tab("tab-1"),
            })
            .await;
        assert_eq!(outcome, Ok(false));
    })
    .await;
}

#[tokio::test]
async fn a_stale_target_token_or_unknown_tab_fails_without_input() {
    local(async {
        let mut harness = Harness::new(|_, _| None).await;
        let (outcome, _) = harness
            .call(ops::Hover {
                tab_id: tab("tab-1"),
                target: ElementTarget::new("not a token").unwrap(),
            })
            .await;
        assert_eq!(
            outcome,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::StaleRef,
                detail: "element is detached".into(),
            }))
        );
        let (outcome, _) = harness
            .call(ops::Hover {
                tab_id: tab("tab-9"),
                target: token(),
            })
            .await;
        assert_eq!(
            outcome,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail: "tab was not found".into(),
            }))
        );
        assert!(harness.methods().is_empty());
    })
    .await;
}

fn held(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|event| matches!(event, Event::PointerHeld { .. }))
        .cloned()
        .collect()
}

fn blocking_tab_two() -> impl Fn(&str, &Value) -> Option<Reply> + 'static {
    |method, params| (method == "input_run" && params["tab"] == "2").then_some(Reply::Never)
}

fn hold_drag() -> ops::DragAt {
    ops::DragAt {
        tab_id: tab("tab-1"),
        start: point(10.0, 10.0),
        end: point(200.0, 50.0),
        scroll: point(0.0, 0.0),
        hold: true,
    }
}

fn blocker() -> ops::Press {
    ops::Press {
        tab_id: tab("tab-2"),
        key: "Enter".into(),
        target: None,
    }
}

#[tokio::test]
async fn a_click_cancelled_while_its_guard_waits_sends_no_input() {
    local(async {
        let mut harness = Harness::new(|method, params| {
            (method == "input_read" && params["name"] == "inputAllowed").then_some(Reply::Never)
        })
        .await;
        let ticket = harness.send(
            ops::Click {
                tab_id: tab("tab-1"),
                target: token(),
                point: None,
            },
            30_000,
        );
        harness.seen_read("inputAllowed").await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        harness.cancel(&ticket);
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert!(events.is_empty());
        assert!(harness.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_click_cancelled_while_waiting_for_the_input_gate_sends_no_input() {
    local(async {
        let mut harness = Harness::new(blocking_tab_two()).await;
        let blocking = harness.send(blocker(), 30_000);
        harness.seen("input_run").await;
        let ticket = harness.send(
            ops::Click {
                tab_id: tab("tab-1"),
                target: token(),
                point: None,
            },
            30_000,
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        harness.cancel(&ticket);
        assert_eq!(
            harness.finish(&ticket).await.0,
            Err(AdapterError::Cancelled)
        );
        harness.cancel(&blocking);
        assert_eq!(
            harness.finish(&blocking).await.0,
            Err(AdapterError::Cancelled)
        );
        assert!(
            !harness
                .handled()
                .contains(&("input_run".to_owned(), "1".to_owned()))
        );
    })
    .await;
}

#[tokio::test]
async fn a_close_tab_cancelled_while_letting_go_keeps_the_tab_open() {
    local(async {
        let mut harness = Harness::new(blocking_tab_two()).await;
        assert_eq!(harness.call(hold_drag()).await.0, Ok(()));
        let blocking = harness.send(blocker(), 30_000);
        harness.seen_read("viewport").await;
        while harness.sent("input_run").len() < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let closing = harness.send(
            ops::CloseTab {
                tab_id: tab("tab-1"),
            },
            30_000,
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        harness.cancel(&closing);
        let (outcome, events) = harness.finish(&closing).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert_eq!(
            held(&events),
            [Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: None,
            }]
        );
        harness.cancel(&blocking);
        assert_eq!(
            harness.finish(&blocking).await.0,
            Err(AdapterError::Cancelled)
        );
        assert!(!harness.methods().contains(&"close_tab".to_owned()));
        assert!(harness.adapter.tabs.borrow().binding(&tab("tab-1")).is_ok());
    })
    .await;
}

#[tokio::test]
async fn a_held_drag_cancelled_before_its_turn_lets_go_once_the_gate_frees() {
    local(async {
        let mut harness = Harness::new(blocking_tab_two()).await;
        assert_eq!(harness.call(hold_drag()).await.0, Ok(()));
        let blocking = harness.send(blocker(), 30_000);
        while harness.sent("input_run").len() < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let dragging = harness.send(
            ops::DragHeld {
                tab_id: tab("tab-1"),
                end: point(300.0, 60.0),
                scroll: None,
                hold: true,
            },
            30_000,
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        harness.cancel(&dragging);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(harness.sent("input_release").is_empty());
        harness.cancel(&blocking);
        let (outcome, events) = harness.finish(&dragging).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert_eq!(
            held(&events),
            [Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: None,
            }]
        );
        assert_eq!(
            harness.finish(&blocking).await.0,
            Err(AdapterError::Cancelled)
        );
        let handled = harness.handled();
        let blocker_recovered = handled
            .iter()
            .position(|call| *call == ("input_pointer".to_owned(), "2".to_owned()))
            .unwrap();
        let released = handled
            .iter()
            .position(|call| *call == ("input_release".to_owned(), "1".to_owned()))
            .unwrap();
        assert!(blocker_recovered < released, "{handled:?}");
        assert_eq!(harness.sent("input_run").len(), 2);
        assert_eq!(harness.adapter.input.borrow().held(&tab("tab-1")), None);
    })
    .await;
}

#[tokio::test]
async fn a_failed_held_drag_lets_go_before_queued_input_runs() {
    local(async {
        let failing = Rc::new(Cell::new(false));
        let fails = Rc::clone(&failing);
        let mut harness = Harness::new(move |method, params| {
            (method == "input_run" && params["tab"] == "1" && fails.get())
                .then(|| Reply::Later(30, Box::new(Reply::Fail("target_moved"))))
        })
        .await;
        assert_eq!(harness.call(hold_drag()).await.0, Ok(()));
        failing.set(true);
        let dragging = harness.send(
            ops::DragHeld {
                tab_id: tab("tab-1"),
                end: point(300.0, 60.0),
                scroll: None,
                hold: true,
            },
            30_000,
        );
        harness.seen_read("viewport").await;
        while harness.sent("input_run").len() < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let queued = harness.send(blocker(), 30_000);
        assert!(harness.finish(&dragging).await.0.is_err());
        assert_eq!(harness.finish(&queued).await.0, Ok(()));
        let handled = harness.handled();
        let released = handled
            .iter()
            .position(|call| *call == ("input_release".to_owned(), "1".to_owned()))
            .unwrap();
        let queued_run = handled
            .iter()
            .position(|call| *call == ("input_run".to_owned(), "2".to_owned()))
            .unwrap();
        assert!(released < queued_run, "{handled:?}");
    })
    .await;
}

#[tokio::test]
async fn input_that_finishes_after_its_tab_is_rebound_leaves_the_new_tab_alone() {
    local(async {
        let mut harness = Harness::new(|method, _| {
            (method == "input_run").then(|| Reply::Later(40, Box::new(Reply::Done(json!({})))))
        })
        .await;
        let ticket = harness.send(hold_drag(), 30_000);
        harness.seen("input_run").await;
        harness.adapter.tabs.borrow_mut().bind(
            crate::private::BrowserKind::Main,
            tab("tab-1"),
            "9".to_owned(),
        );
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(visible(&events), 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::PointerHeld { .. }))
        );
        let state = harness.adapter.input.borrow();
        assert_eq!(state.held(&tab("tab-1")), None);
        assert!(!state.known.pointers.contains_key(&tab("tab-1")));
    })
    .await;
}

#[tokio::test]
async fn input_that_finishes_after_the_channel_is_replaced_leaves_the_new_browser_alone() {
    local(async {
        let mut harness = Harness::new(|method, _| {
            (method == "input_run").then(|| Reply::Later(40, Box::new(Reply::Done(json!({})))))
        })
        .await;
        let ticket = harness.send(hold_drag(), 30_000);
        harness.seen("input_run").await;
        let (ours, _peer) = UnixStream::pair().unwrap();
        let (replacement, _reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
        if let Browser::Scripted(browser) = &mut *harness.adapter.browser.borrow_mut() {
            browser.channel = Some(replacement);
        }
        let (outcome, events) = harness.finish(&ticket).await;
        assert_eq!(outcome, Ok(()));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::PointerHeld { .. }))
        );
        let state = harness.adapter.input.borrow();
        assert_eq!(state.held(&tab("tab-1")), None);
        assert!(!state.known.pointers.contains_key(&tab("tab-1")));
    })
    .await;
}

#[tokio::test]
async fn a_cancel_during_the_challenge_widget_delay_ends_it_at_once() {
    local(async {
        let mut harness = Harness::new(|method, params| match method {
            "input_frames" => Some(Reply::Done(json!([]))),
            "input_read" if params["name"] == "widgets" => {
                Some(content(json!([{"box": [0, 0, 300, 65]}])))
            }
            _ => None,
        })
        .await;
        let ticket = harness.send(
            ops::ClickChallengeCheckbox {
                tab_id: tab("tab-1"),
            },
            30_000,
        );
        harness.seen_read("widgets").await;
        let waited = Stopwatch::start();
        harness.cancel(&ticket);
        let (outcome, _) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert!(waited.elapsed() < Duration::from_millis(500));
        assert!(harness.sent("input_run").is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_checkbox_reply_without_a_box_is_a_key_error() {
    local(async {
        let mut harness = Harness::new(|method, _| {
            (method == "input_frames").then(|| {
                Reply::Done(json!([{"frameId": 3, "result": {"value": {"checked": false}}}]))
            })
        })
        .await;
        let (outcome, _) = harness
            .call(ops::ClickChallengeCheckbox {
                tab_id: tab("tab-1"),
            })
            .await;
        assert_eq!(
            outcome,
            Err(AdapterError::from(Failure::Unexpected("KeyError")))
        );
    })
    .await;
}

#[tokio::test]
async fn a_scroll_that_runs_out_of_time_still_forgets_its_scroller() {
    local(async {
        let mut harness = Harness::new(|method, params| match (method, params["name"].as_str()) {
            ("input_run", _) => Some(Reply::Never),
            ("input_read", Some("scrollRoute")) => Some(content(json!({
                "token": "s1",
                "wheel": {"point": [400.0, 300.0], "still": true, "same": true},
            }))),
            ("input_read", Some("scrollerState")) => Some(content(json!([0.0, 1000.0, 120.0]))),
            _ => None,
        })
        .await;
        let ticket = harness.send(
            ops::Scroll {
                tab_id: tab("tab-1"),
                direction: ScrollDirection::Down,
                pixels: 300,
                target: Some(token()),
            },
            1500,
        );
        let (outcome, _) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
        let forgotten = harness
            .sent("input_read")
            .into_iter()
            .filter(|params| params["name"] == "forgetScroller")
            .collect::<Vec<_>>();
        assert_eq!(forgotten.len(), 1);
        assert_eq!(forgotten[0]["args"]["token"], "s1");
    })
    .await;
}

#[tokio::test]
async fn a_cancel_during_a_watched_click_at_capture_does_not_press() {
    local(async {
        let mut harness = Harness::new(|method, _| match method {
            "page_run" => Some(Reply::Never),
            _ => None,
        })
        .await;
        let ticket = harness.send(
            ops::ClickAt {
                tab_id: tab("tab-1"),
                point: point(400.0, 300.0),
                scroll: point(0.0, 0.0),
                watch: Some(Bounds {
                    x: FiniteF64::new(0.0).unwrap(),
                    y: FiniteF64::new(0.0).unwrap(),
                    width: FiniteF64::new(200.0).unwrap(),
                    height: FiniteF64::new(200.0).unwrap(),
                }),
            },
            30_000,
        );
        harness.seen("page_run").await;
        harness.cancel(&ticket);
        let (outcome, _) = harness.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert_eq!(harness.sent("input_run").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn press_passes_exact_enclosing_focus_and_resolved_tab_holder() {
    local(async {
        let mut enclosing = Harness::new(|method, params| match params["name"].as_str() {
            Some("tabDistance") => Some(content(json!(null))),
            Some("takeFocus") => Some(content(json!({
                "holder": {"$element": "el-99", "$document": "doc-1"},
                "exact": true,
            }))),
            Some(name) if method == "input_read" => unfocused(name, params),
            _ => None,
        })
        .await;
        assert_eq!(enclosing.call(press_enter()).await.0, Ok(()));
        let runs = enclosing.sent("input_run");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["focus"]["target"]["$element"], "el-99");
        assert_eq!(runs[0]["focus"]["exact"], true);

        let mut labelled = Harness::new(|method, params| match params["name"].as_str() {
            Some("tabDistance") => Some(content(json!({
                "distance": 0,
                "holder": {"$element": "el-77", "$document": "doc-1"},
            }))),
            Some(name) if method == "input_read" => unfocused(name, params),
            _ => None,
        })
        .await;
        assert_eq!(labelled.call(press_enter()).await.0, Ok(()));
        let runs = labelled.sent("input_run");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["focus"]["target"]["$element"], "el-77");
        assert!(runs[0]["focus"].get("exact").is_none());
    })
    .await;
}
