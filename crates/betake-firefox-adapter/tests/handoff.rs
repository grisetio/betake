#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Bounds, Crop, CropChange, CropSet, EncodedCodec, EncodedHeader, EncodedMessage,
    EncodedProfile, FocusedField, ForwardedInput, LoginRole, Point, PointerMove, StreamApplied,
    StreamEndReason, WindowRoom, WindowSize,
};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, Event, FiniteF64, FromAdapter, MINORS, Outcome, StreamId,
    TabId, Ticket, ops,
};
use serde_json::{Value, json};
use tokio::time::Instant;

fn sleep_ms(ms: u64) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async { tokio::time::sleep(Duration::from_millis(ms)).await });
}

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;

struct Scene {
    directory: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-handoff-{name}-{}-{id}", std::process::id()));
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
        assert!(matches!(driven.next(), FromAdapter::Welcomed(_)));
        assert!(matches!(
            driven.next(),
            FromAdapter::Event(Event::LaunchConfiguration { .. })
        ));
        driven
    }

    fn flush(&mut self) {
        let Some(input) = self.input.as_mut() else {
            return;
        };
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                input.write_all(chunk).unwrap();
            }
        }
        input.flush().unwrap();
        self.session.transmitted();
    }

    fn next(&mut self) -> FromAdapter {
        loop {
            if let Some(message) = self.session.poll_message().unwrap() {
                return message;
            }
            let output = self.output.as_mut().unwrap();
            let mut chunk = vec![0u8; READ_BYTES];
            let read = output.read(&mut chunk).unwrap();
            assert!(read > 0, "the adapter closed stdout before replying");
            self.session.extend(&chunk[..read]);
        }
    }

    fn send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap();
        self.flush();
        ticket
    }

    fn finish<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        loop {
            match self.next() {
                FromAdapter::Event(event) => self.events.push(event),
                FromAdapter::Completed(completion) => {
                    if let Ok(outcome) = ticket.claim(completion) {
                        return outcome;
                    }
                }
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => panic!("unexpected adapter message: {other:?}"),
            }
        }
    }

    fn call<C: Call>(&mut self, call: C) -> Outcome<C::Output> {
        let ticket = self.send(call, 15_000);
        self.finish(&ticket)
    }

    fn boot_with_tab(&mut self) -> TabId {
        self.call(ops::Start {}).unwrap();
        let tab = self
            .call(ops::CreateTab {
                url: None,
                tab_id: None,
                jar: None,
            })
            .unwrap();
        tab.tab_id
    }

    fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    fn shutdown(mut self) -> ExitStatus {
        drop(self.input.take());
        drop(self.output.take());
        self.child.wait().unwrap()
    }
}

fn boot_replies(extra: Vec<Value>) -> Value {
    let mut replies = vec![
        json!({"method": "ping", "result": {}, "repeat": true}),
        json!({"method": "open_tab", "result": {"tab": "1", "url": "https://example.test/", "title": "Example"}}),
        json!({"method": "stream_stop", "result": {}, "repeat": true}),
        json!({"method": "input_release", "result": {"released": 1}, "repeat": true}),
    ];
    replies.extend(extra);
    json!({"replies": replies})
}

fn f64_of(value: f64) -> FiniteF64 {
    FiniteF64::new(value).unwrap()
}

fn pt(x: f64, y: f64) -> Point {
    Point {
        x: f64_of(x),
        y: f64_of(y),
    }
}

#[test]
fn stream_close_teardown_invariant_writes_nothing_after_close_result() {
    let scene = Scene::new("close-invariant");
    let script = boot_replies(vec![json!({
        "method": "stream_start",
        "result": {"source": "snapshot"},
        "stream_generator": {
            "kind": "jpeg",
            "fps": 120,
            "duration_ms": 2_000,
            "payload_bytes": 1024,
            "width": 1280,
            "height": 720,
            "ignore_stop": true,
        },
    })]);
    let mut driven = Driven::start(&scene, &script);
    let tab_id = driven.boot_with_tab();

    let ticket = driven.send(ops::StreamFramesOpen { tab_id }, 15_000);
    driven.finish(&ticket).unwrap();
    let stream = StreamId::from(ticket.id());

    let mut received = 0usize;
    while received < 5 {
        if let FromAdapter::Event(Event::StreamFrame { stream: got, frame }) = driven.next() {
            assert_eq!(got, stream);
            assert_eq!((frame.width, frame.height), (1280, 720));
            received += 1;
        }
    }

    driven.call(ops::StreamClose { stream }).unwrap();
    driven.take_events();

    for _ in 0..5 {
        sleep_ms(30);
        driven.call(ops::Sync {}).unwrap();
    }
    let after = driven.take_events();
    assert!(
        after.iter().all(|event| !matches!(
            event,
            Event::StreamFrame { stream: got, .. }
                | Event::StreamEncoded { stream: got, .. }
                | Event::StreamEnded { stream: got, .. }
                if *got == stream
        )),
        "wrote stream event after stream_close result: {after:?}"
    );
    assert!(scene.methods().contains(&"stream_stop".to_owned()));
    assert!(scene.methods().contains(&"input_release".to_owned()));

    driven.call(ops::Stop {}).unwrap();
    assert!(driven.shutdown().success());
}

#[test]
fn stream_ended_on_tab_closed_and_browser_crash_writes_nothing_after() {
    let scene = Scene::new("ended-invariant");
    let script = boot_replies(vec![
        json!({
            "method": "open_tab",
            "result": {"tab": "2", "url": "https://example.test/two", "title": "Two"},
        }),
        json!({
            "method": "stream_start",
            "result": {"source": "snapshot"},
            "repeat": true,
            "stream_generator": {
                "kind": "jpeg",
                "fps": 120,
                "duration_ms": 2_000,
                "payload_bytes": 512,
                "ignore_stop": true,
            },
        }),
        json!({
            "method": "close_tab",
            "result": {},
        }),
        json!({
            "method": "window_room",
            "silent": true,
            "exit": 1,
        }),
    ]);
    let mut driven = Driven::start(&scene, &script);
    let tab_id = driven.boot_with_tab();

    let ticket = driven.send(
        ops::StreamFramesOpen {
            tab_id: tab_id.clone(),
        },
        15_000,
    );
    driven.finish(&ticket).unwrap();
    let stream = StreamId::from(ticket.id());

    loop {
        if matches!(
            driven.next(),
            FromAdapter::Event(Event::StreamFrame { stream: got, .. }) if got == stream
        ) {
            break;
        }
    }

    driven.call(ops::CloseTab { tab_id }).unwrap();
    let events = driven.take_events();
    let ended_at = events
        .iter()
        .position(|event| {
            matches!(
                event,
                Event::StreamEnded {
                    stream: got,
                    reason: StreamEndReason::TabClosed,
                } if *got == stream
            )
        })
        .expect("StreamEnded was not emitted on CloseTab");
    assert!(
        events[ended_at + 1..].iter().all(|event| !matches!(
            event,
            Event::StreamFrame { stream: got, .. }
                | Event::StreamEncoded { stream: got, .. }
                | Event::StreamEnded { stream: got, .. }
                if *got == stream
        )),
        "wrote stream data after StreamEnded: {:?}",
        &events[ended_at..]
    );

    for _ in 0..4 {
        sleep_ms(30);
        driven.call(ops::Sync {}).unwrap();
    }
    assert!(driven.take_events().is_empty());

    let tab2 = driven
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap()
        .tab_id;
    let ticket2 = driven.send(
        ops::StreamFramesOpen {
            tab_id: tab2.clone(),
        },
        15_000,
    );
    driven.finish(&ticket2).unwrap();
    let stream2 = StreamId::from(ticket2.id());
    loop {
        if matches!(
            driven.next(),
            FromAdapter::Event(Event::StreamFrame { stream: got, .. }) if got == stream2
        ) {
            break;
        }
    }

    let crashed = driven.call(ops::WindowRoom { tab_id: tab2 });
    assert!(crashed.is_err());
    let mut crash_events = driven.take_events();
    while !crash_events.iter().any(|event| {
        matches!(
            event,
            Event::StreamEnded {
                stream: got,
                reason: StreamEndReason::EngineStopped,
            } if *got == stream2
        )
    }) {
        if let FromAdapter::Event(event) = driven.next() {
            crash_events.push(event);
        }
    }
    let ended2_at = crash_events
        .iter()
        .position(|event| {
            matches!(
                event,
                Event::StreamEnded {
                    stream: got,
                    reason: StreamEndReason::EngineStopped,
                } if *got == stream2
            )
        })
        .unwrap();
    assert!(
        crash_events[ended2_at + 1..].iter().all(|event| !matches!(
            event,
            Event::StreamFrame { stream: got, .. }
                | Event::StreamEncoded { stream: got, .. }
                | Event::StreamEnded { stream: got, .. }
                if *got == stream2
        )),
        "wrote stream data after crash StreamEnded: {:?}",
        &crash_events[ended2_at..]
    );
    for _ in 0..3 {
        sleep_ms(30);
        driven.call(ops::Sync {}).unwrap();
    }
    assert!(driven.take_events().is_empty());

    driven.call(ops::Stop {}).unwrap();
    assert!(driven.shutdown().success());
}

#[test]
fn stop_and_recover_end_active_streams_before_returning() {
    let scene = Scene::new("stop-recover");
    let script = boot_replies(vec![json!({
        "method": "stream_start",
        "result": {"source": "snapshot"},
        "repeat": true,
        "stream_generator": {
            "kind": "jpeg",
            "fps": 60,
            "duration_ms": 2_000,
            "payload_bytes": 512,
        },
    })]);
    let mut driven = Driven::start(&scene, &script);
    let tab1 = driven.boot_with_tab();
    let open1 = driven.send(ops::StreamFramesOpen { tab_id: tab1 }, 15_000);
    driven.finish(&open1).unwrap();
    let stream1 = StreamId::from(open1.id());
    loop {
        if matches!(
            driven.next(),
            FromAdapter::Event(Event::StreamFrame { stream: got, .. }) if got == stream1
        ) {
            break;
        }
    }

    driven.call(ops::Recover {}).unwrap();
    let recover_events = driven.take_events();
    assert!(recover_events.contains(&Event::StreamEnded {
        stream: stream1,
        reason: StreamEndReason::EngineStopped,
    }));
    assert!(scene.methods().contains(&"stream_stop".to_owned()));
    assert!(scene.methods().contains(&"input_release".to_owned()));

    let tab2 = driven
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap()
        .tab_id;
    let open2 = driven.send(ops::StreamFramesOpen { tab_id: tab2 }, 15_000);
    driven.finish(&open2).unwrap();
    let stream2 = StreamId::from(open2.id());
    loop {
        if matches!(
            driven.next(),
            FromAdapter::Event(Event::StreamFrame { stream: got, .. }) if got == stream2
        ) {
            break;
        }
    }

    driven.call(ops::Stop {}).unwrap();
    let stop_events = driven.take_events();
    assert!(stop_events.contains(&Event::StreamEnded {
        stream: stream2,
        reason: StreamEndReason::EngineStopped,
    }));
    assert!(driven.shutdown().success());
}

#[test]
fn slow_reader_bounds_stream_lane_and_does_not_delay_control_messages() {
    let scene = Scene::new("slow-reader");
    let script = boot_replies(vec![
        json!({
            "method": "stream_start",
            "result": {"source": "snapshot"},
            "stream_generator": {
                "kind": "jpeg",
                "fps": 60,
                "duration_ms": 3_000,
                "payload_bytes": 120_000,
                "width": 1280,
                "height": 720,
            },
        }),
        json!({
            "method": "window_room",
            "result": {
                "normal": {"width": 1440, "height": 824},
                "chrome": {"width": 0, "height": 85},
                "available_height": 824,
            },
            "repeat": true,
        }),
    ]);
    let mut driven = Driven::start(&scene, &script);
    let tab_id = driven.boot_with_tab();

    let ticket = driven.send(
        ops::StreamFramesOpen {
            tab_id: tab_id.clone(),
        },
        15_000,
    );
    driven.finish(&ticket).unwrap();
    let stream = StreamId::from(ticket.id());

    let mut rtts = Vec::new();
    let mut frames_seen = 0usize;
    for _ in 0..10 {
        sleep_ms(100);
        let sent = Instant::now();
        let room = driven
            .call(ops::WindowRoom {
                tab_id: tab_id.clone(),
            })
            .unwrap()
            .unwrap();
        rtts.push(sent.elapsed());
        assert_eq!(
            room,
            WindowRoom {
                normal: WindowSize {
                    width: 1440,
                    height: 824,
                },
                chrome: WindowSize {
                    width: 0,
                    height: 85,
                },
                available_height: 824,
            }
        );
        frames_seen += driven
            .take_events()
            .into_iter()
            .filter(|event| matches!(event, Event::StreamFrame { .. }))
            .count();
    }

    rtts.sort();
    let median = rtts[rtts.len() / 2];
    assert!(
        median < Duration::from_millis(200),
        "control RTT was delayed under slow reader: median={median:?} all={rtts:?}"
    );
    assert!(frames_seen >= 1, "expected at least one streamed frame");

    driven.call(ops::StreamClose { stream }).unwrap();
    driven.call(ops::Stop {}).unwrap();
    assert!(driven.shutdown().success());
}

#[test]
fn forwarded_input_focused_field_and_window_sizing_work_end_to_end() {
    let scene = Scene::new("handoff-ops");
    let script = boot_replies(vec![
        json!({
            "method": "input_read",
            "result": {
                "value": {
                    "width": 600,
                    "height": 795,
                    "clientWidth": 600,
                    "clientHeight": 795,
                    "scrollX": 0,
                    "scrollY": 0,
                    "screenX": 100,
                    "screenY": 40,
                }
            },
            "repeat": true,
        }),
        json!({"method": "input_run", "result": {}, "repeat": true}),
        json!({
            "method": "field_focused",
            "result": {
                "password": true,
                "rect": [60, 80, 240, 32],
                "caret": [64, 84, 2, 20],
                "login": "current-password",
                "paired": true,
            },
        }),
        json!({"method": "window_size", "result": {"width": 600, "height": 795}}),
        json!({
            "method": "stream_start",
            "error": {"class": "unsupported_codec"},
        }),
    ]);
    let mut driven = Driven::start(&scene, &script);
    let tab_id = driven.boot_with_tab();

    driven
        .call(ops::SizeWindow {
            tab_id: tab_id.clone(),
            size: Some(WindowSize {
                width: 600,
                height: 880,
            }),
        })
        .unwrap();

    driven
        .call(ops::ForwardInput {
            tab_id: tab_id.clone(),
            event: ForwardedInput::PointerMove(PointerMove {
                point: pt(50.0, 60.0),
            }),
        })
        .unwrap();

    let field = driven
        .call(ops::FocusedField {
            tab_id: tab_id.clone(),
        })
        .unwrap();
    assert_eq!(
        field,
        FocusedField {
            editable: true,
            password: true,
            r#box: Some(Bounds {
                x: f64_of(60.0),
                y: f64_of(80.0),
                width: f64_of(240.0),
                height: f64_of(32.0),
            }),
            caret: Some(Bounds {
                x: f64_of(64.0),
                y: f64_of(84.0),
                width: f64_of(2.0),
                height: f64_of(20.0),
            }),
            login: LoginRole::CurrentPassword,
            paired: true,
        }
    );

    let encoded_err = driven
        .call(ops::StreamEncodedOpen {
            tab_id: tab_id.clone(),
            codec: EncodedCodec::H264,
            stills: true,
            profile: EncodedProfile::ConstrainedBaseline,
            bitrate: Some(1_000_000),
            max_fps: None,
            width: None,
            height: None,
        })
        .unwrap_err();
    assert_eq!(encoded_err, AdapterError::UnsupportedCodec);

    driven.call(ops::Stop {}).unwrap();
    assert!(driven.shutdown().success());
}

#[test]
fn encoded_stream_and_control_work_end_to_end_when_compositor_is_present() {
    let scene = Scene::new("encoded-e2e");
    let script = boot_replies(vec![
        json!({
            "method": "stream_start",
            "result": {"source": "compositor"},
            "stream_generator": {
                "kind": "h264",
                "fps": 60,
                "count": 10,
                "payload_bytes": 4096,
                "width": 1280,
                "height": 720,
                "key_every": 5,
            },
        }),
        json!({
            "method": "stream_control",
            "result": {
                "bitrate": 800_000,
                "max_fps": 30,
                "width": 960,
                "height": 540,
                "crop": {"x": 8, "y": 16, "width": 640, "height": 360},
            },
        }),
    ]);
    let mut driven = Driven::start(&scene, &script);
    let tab_id = driven.boot_with_tab();

    let ticket = driven.send(
        ops::StreamEncodedOpen {
            tab_id: tab_id.clone(),
            codec: EncodedCodec::H264,
            stills: false,
            profile: EncodedProfile::ConstrainedBaseline,
            bitrate: Some(1_500_000),
            max_fps: Some(60),
            width: Some(1280),
            height: Some(720),
        },
        15_000,
    );
    driven.finish(&ticket).unwrap();
    let stream = StreamId::from(ticket.id());

    let mut received = Vec::new();
    while received.len() < 3 {
        if let FromAdapter::Event(Event::StreamEncoded {
            stream: got,
            message:
                EncodedMessage {
                    header: EncodedHeader::Frame(unit),
                    payload,
                },
        }) = driven.next()
        {
            assert_eq!(got, stream);
            assert_eq!(unit.codec, EncodedCodec::H264);
            assert_eq!(payload.len(), 4096);
            received.push((unit.composite, unit.key));
        }
    }
    assert_eq!(received[0], (1, true));

    let applied = driven
        .call(ops::StreamControl {
            tab_id,
            bitrate: Some(800_000),
            max_fps: Some(30),
            width: Some(960),
            height: Some(540),
            crop: CropChange::Set(CropSet {
                crop: Crop {
                    x: 8,
                    y: 16,
                    width: 640,
                    height: 360,
                },
            }),
            keyframe: true,
        })
        .unwrap();
    assert_eq!(
        applied,
        StreamApplied {
            bitrate: Some(800_000),
            max_fps: Some(30),
            width: Some(960),
            height: Some(540),
            crop: Some(Crop {
                x: 8,
                y: 16,
                width: 640,
                height: 360,
            }),
        }
    );

    driven.call(ops::StreamClose { stream }).unwrap();
    driven.take_events();
    driven.call(ops::Sync {}).unwrap();
    assert!(driven.take_events().is_empty());

    driven.call(ops::Stop {}).unwrap();
    assert!(driven.shutdown().success());
}
