use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Bounds, Crop, CropChange, CropSet, DiagnosticStage, DriverFailure, EncodedCodec,
    EncodedHeader, EncodedMessage, EncodedProfile, EncodedStill, EncodedUnit, ErrorCode,
    FilledLogin, FocusedField, ForwardedInput, Frame, KeyPress, KeyStroke, LoginRole, PanGesture,
    PanPhase, PastedText, PathPoint, PlainFailure, Point as ProtocolPoint, PointerAim,
    PointerButton, PointerMove, PointerPath, PointerPress, PointerTap, Rectangle, SanitizedCause,
    StreamApplied, StreamEndReason, TextEntry, WheelTurn, WindowRoom, WindowSize,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, Call, DeadlineMs, Event, FiniteF64, FromAdapter, MINORS, Outcome,
    StreamId, TabId, Ticket, ops,
};
use betake_firefox::keys::Editing;
use betake_firefox::launch::{PatchGates, Prefs};
use betake_firefox::plan::{
    Draws, Plan, Point, SETTLE_DELAY_SECONDS, VIEWER_SETTLE_SECONDS, admitted_ms,
};
use betake_firefox::wire::command::FrameSource;
use betake_firefox::wire::json::Json as WireJson;
use betake_profile_guard::ShutdownPolicy;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Notify, mpsc};
use tokio::task::LocalSet;

use super::window::window_room_of;
use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::config::Config;
use crate::extension_wire::{Frame as WireFrame, FrameDecoder, encode_binary, encode_message};
use crate::input::InputState;
use crate::lifecycle::Browser;
use crate::outbox::{Outbox, STREAM_LANE_MESSAGES};
use crate::private::BrowserKind;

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

struct Seeded(u64);

impl Seeded {
    fn next_unit(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

impl Draws for Seeded {
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next_unit()
    }

    fn log_normal(&mut self, median: f64, spread: f64) -> f64 {
        let u1 = self.next_unit().max(1e-12);
        let u2 = self.next_unit();
        let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
        median * (z * spread).exp()
    }

    fn integer(&mut self, low: i64, high: i64) -> i64 {
        let span = (high - low + 1).max(1) as u64;
        low + ((self.next_unit() * (span as f64)) as i64).min((span - 1) as i64)
    }
}

fn pt(x: f64, y: f64) -> ProtocolPoint {
    ProtocolPoint {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn f64_of(value: f64) -> FiniteF64 {
    FiniteF64::new(value).unwrap()
}

fn tab() -> TabId {
    TabId::new("tab-1")
}

fn without_timeout(value: &Value) -> Value {
    let mut cleaned = value.clone();
    if let Some(fields) = cleaned.as_object_mut() {
        fields.remove("timeoutMs");
    }
    cleaned
}

fn default_view() -> Value {
    json!({
        "clientWidth": 800,
        "clientHeight": 600,
        "scrollX": 0,
        "scrollY": 0,
        "screenX": 100,
        "screenY": 40,
    })
}

fn viewport(width: i64, height: i64) -> Value {
    json!({
        "width": width,
        "height": height,
        "clientWidth": width,
        "clientHeight": height,
        "scrollX": 0,
        "scrollY": 0,
        "screenX": 100,
        "screenY": 40,
    })
}

fn jpeg_header(stream: u64, width: u32, height: u32) -> Value {
    json!({"type": "frame", "stream": stream, "width": width, "height": height})
}

fn unit_header(stream: u64, composite: u64, key: bool) -> Value {
    json!({
        "type": "frame",
        "stream": stream,
        "codec": "h264",
        "composite": composite,
        "timestamp_us": 16_667,
        "key": key,
        "width": 1512,
        "height": 982,
        "profile": "42e01f",
        "source": {"x": 0, "y": 0, "width": 3024, "height": 1964},
        "device_pixel_ratio": 2,
    })
}

fn still_header(stream: u64, composite: u64) -> Value {
    json!({
        "type": "still",
        "stream": stream,
        "codec": "png",
        "composite": composite,
        "x": 10,
        "y": 20,
        "width": 300,
        "height": 40,
        "device_pixel_ratio": 2,
    })
}

const ANNEX_B: &[u8] = b"\x00\x00\x00\x01\x67\x42\xe0\x1f";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8";

#[derive(Default)]
struct Latch {
    set: Cell<bool>,
    notify: Notify,
}

impl Latch {
    fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    fn set(&self) {
        if !self.set.replace(true) {
            self.notify.notify_waiters();
        }
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.set.get() {
                return;
            }
            notified.await;
        }
    }
}

enum Reply {
    Done(Value),
    Fail(&'static str),
    Wait(Rc<Latch>, Box<Reply>),
    SendThen(Vec<Vec<u8>>, Box<Reply>),
}

type Answer = Rc<dyn Fn(&str, &Value) -> Option<Reply>>;
type Log = Rc<RefCell<Vec<(String, Value)>>>;

#[derive(Clone, Default)]
struct Sink {
    bytes: Arc<Mutex<Vec<u8>>>,
    gate: Arc<(Mutex<(bool, bool)>, std::sync::Condvar)>,
}

impl Sink {
    fn pause(&self) {
        let mut state = self.gate.0.lock().unwrap();
        state.0 = true;
        state.1 = false;
    }

    fn resume(&self) {
        let mut state = self.gate.0.lock().unwrap();
        state.0 = false;
        self.gate.1.notify_all();
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.gate.0.lock().unwrap();
        while state.0 {
            if !state.1 {
                state.1 = true;
                self.gate.1.notify_all();
            }
            state = self.gate.1.wait(state).unwrap();
        }
        drop(state);
        self.bytes.lock().unwrap().extend_from_slice(buf);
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
            Reply::Wait(latch, next) => {
                latch.wait().await;
                reply = *next;
            }
            Reply::SendThen(frames, next) => {
                for frame in frames {
                    let _ = sent.send(frame);
                }
                reply = *next;
            }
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

fn default_reply(method: &str, params: &Value) -> Reply {
    match (method, params["name"].as_str()) {
        ("input_read", Some("viewport")) => Reply::Done(json!({ "value": default_view() })),
        ("input_pointer", _) => Reply::Done(Value::Null),
        ("field_paste", _) => Reply::Done(json!(true)),
        ("pan_alike", _) => Reply::Done(json!(false)),
        ("field_focused", _) => Reply::Done(Value::Null),
        ("input_run", _) => {
            let has_clear = params["steps"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(|step| step["kind"] == "clear"));
            if has_clear {
                Reply::Done(json!({ "pasted": true }))
            } else {
                Reply::Done(json!({}))
            }
        }
        _ => Reply::Done(json!({})),
    }
}

async fn serve(
    peer: UnixStream,
    answer: Answer,
    log: Log,
    sent: mpsc::UnboundedSender<Vec<u8>>,
    mut outgoing: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    let (mut read, mut write) = peer.into_split();
    tokio::task::spawn_local(async move {
        while let Some(bytes) = outgoing.recv().await {
            if bytes.is_empty() {
                drop(write);
                return;
            }
            if write.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let mut decoder = FrameDecoder::default();
    loop {
        let body = loop {
            if let Ok(Some(WireFrame::Message(body))) = decoder.next_frame() {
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
        let reply = answer(&method, &params).unwrap_or_else(|| default_reply(&method, &params));
        tokio::task::spawn_local(respond(reply, message["id"].clone(), sent.clone()));
    }
}

struct Harness {
    adapter: Rc<Adapter>,
    written: Sink,
    broker: BrokerSession,
    cursor: usize,
    log: Log,
    peer: mpsc::UnboundedSender<Vec<u8>>,
    stashed: Vec<FromAdapter>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.written.resume();
    }
}

impl Harness {
    async fn with(
        editing: Editing,
        source: FrameSource,
        answer: impl Fn(&str, &Value) -> Option<Reply> + 'static,
    ) -> Self {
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
        adapter.handoff.borrow_mut().set_editing(editing);
        let (ours, peer_stream) = UnixStream::pair().unwrap();
        let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
        if let Browser::Scripted(browser) = &mut *adapter.browser.borrow_mut() {
            browser.channel = Some(Rc::clone(&channel));
            browser.stream_source = source;
        }
        let reader_adapter = Rc::clone(&adapter);
        tokio::task::spawn_local(async move {
            reader
                .run(
                    &channel,
                    |event| reader_adapter.extension_event(BrowserKind::Main, event),
                    |header, payload| {
                        reader_adapter.extension_binary(
                            BrowserKind::Main,
                            &channel,
                            header,
                            payload,
                        );
                    },
                )
                .await;
            reader_adapter.channel_closed(BrowserKind::Main, &channel);
        });
        let log = Log::default();
        let (peer, outgoing) = mpsc::unbounded_channel();
        tokio::task::spawn_local(serve(
            peer_stream,
            Rc::new(answer),
            Rc::clone(&log),
            peer.clone(),
            outgoing,
        ));
        adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Main, tab(), "7".to_owned());
        let mut harness = Self {
            adapter,
            written,
            broker: BrokerSession::new(MINORS.to_vec()).unwrap(),
            cursor: 0,
            log,
            peer,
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

    async fn new(answer: impl Fn(&str, &Value) -> Option<Reply> + 'static) -> Self {
        Self::with(Editing::Macos, FrameSource::Snapshot, answer).await
    }

    async fn compositor(answer: impl Fn(&str, &Value) -> Option<Reply> + 'static) -> Self {
        Self::with(Editing::Macos, FrameSource::Compositor, answer).await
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

    fn push_binary(&self, header: &Value, payload: &[u8]) {
        let bytes = encode_binary(&serde_json::to_vec(header).unwrap(), payload).unwrap();
        let _ = self.peer.send(bytes);
    }

    fn push_event(&self, event: &Value) {
        let bytes = encode_message(&serde_json::to_vec(event).unwrap()).unwrap();
        let _ = self.peer.send(bytes);
    }

    fn drop_channel(&self) {
        let _ = self.peer.send(Vec::new());
    }

    async fn next(&mut self) -> FromAdapter {
        loop {
            if let Some(message) = self.broker.poll_message().unwrap() {
                return message;
            }
            let fresh = {
                let bytes = self.written.bytes.lock().unwrap();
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

    fn drain_now(&mut self) -> Vec<FromAdapter> {
        let fresh = {
            let bytes = self.written.bytes.lock().unwrap();
            let fresh = bytes[self.cursor..].to_vec();
            self.cursor = bytes.len();
            fresh
        };
        if !fresh.is_empty() {
            self.broker.extend(&fresh);
        }
        let mut messages = std::mem::take(&mut self.stashed);
        while let Some(message) = self.broker.poll_message().unwrap() {
            messages.push(message);
        }
        messages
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
                | FromAdapter::Violation(_)) => panic!("unexpected message {other:?}"),
            }
        }
    }

    async fn call<C: Call>(&mut self, call: C) -> (Outcome<C::Output>, Vec<Event>) {
        let ticket = self.send(call, 30_000);
        self.finish(&ticket).await
    }

    async fn forward(&mut self, event: ForwardedInput) -> Outcome<()> {
        let (outcome, _) = self
            .call(ops::ForwardInput {
                tab_id: tab(),
                event,
            })
            .await;
        outcome
    }

    async fn open_frames(&mut self) -> StreamId {
        let ticket = self.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
        let (outcome, _) = self.finish(&ticket).await;
        outcome.unwrap();
        StreamId::from(ticket.id())
    }

    async fn close_stream(&mut self, stream: StreamId) -> Vec<Event> {
        let (outcome, events) = self.call(ops::StreamClose { stream }).await;
        outcome.unwrap();
        events
    }

    async fn pan(&mut self, point: ProtocolPoint, updates: usize) {
        self.forward(ForwardedInput::PanGesture(PanGesture {
            point: point.clone(),
            phase: PanPhase::Begin,
            delta: pt(0.0, 0.0),
        }))
        .await
        .unwrap();
        for _ in 0..updates {
            self.forward(ForwardedInput::PanGesture(PanGesture {
                point: point.clone(),
                phase: PanPhase::Update,
                delta: pt(-4.0, 120.0),
            }))
            .await
            .unwrap();
        }
        self.forward(ForwardedInput::PanGesture(PanGesture {
            point,
            phase: PanPhase::End,
            delta: pt(0.0, 0.0),
        }))
        .await
        .unwrap();
    }

    fn methods(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.log
            .borrow()
            .iter()
            .map(|(method, params)| (method.clone(), without_timeout(params)))
            .collect()
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        self.log
            .borrow()
            .iter()
            .filter(|(sent, _)| sent == method)
            .map(|(_, params)| without_timeout(params))
            .collect()
    }

    fn runs(&self) -> Vec<Value> {
        self.sent("input_run")
    }

    fn steps(&self) -> Vec<Value> {
        self.runs()
            .into_iter()
            .flat_map(|run| run["steps"].as_array().cloned().unwrap_or_default())
            .collect()
    }

    fn run_keys(&self) -> Vec<Vec<(String, Option<String>)>> {
        self.runs()
            .into_iter()
            .map(|run| {
                run["steps"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|step| {
                        matches!(
                            step["kind"].as_str(),
                            Some("keydown" | "keyup" | "copy" | "clear")
                        )
                    })
                    .map(|step| {
                        let kind = step["kind"].as_str().unwrap().to_owned();
                        let value = step
                            .get("key")
                            .or_else(|| step.get("text"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        (kind, value)
                    })
                    .collect()
            })
            .collect()
    }

    async fn settle(&self) {
        for _ in 0..8 {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

fn local<F: std::future::Future<Output = ()>>(future: F) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    LocalSet::new().block_on(&runtime, future);
}

fn local_paused<F: std::future::Future<Output = ()>>(future: F) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    LocalSet::new().block_on(&runtime, future);
}

#[test]
fn frames_reach_the_viewer_only_while_its_stream_runs() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let stream = h.open_frames().await;
        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        h.push_binary(&jpeg_header(2, 10, 20), JPEG);
        h.push_binary(
            &json!({"type": "other", "stream": 1, "width": 1, "height": 1}),
            b"x",
        );
        h.push_binary(&jpeg_header(1, 10, 20), b"");
        let received = match h.next().await {
            FromAdapter::Event(Event::StreamFrame { stream: got, frame }) => {
                assert_eq!(got, stream);
                frame
            }
            other @ (FromAdapter::Welcomed(_)
            | FromAdapter::Refused(_)
            | FromAdapter::Event(_)
            | FromAdapter::Completed(_)
            | FromAdapter::Violation(_)) => panic!("expected StreamFrame, got {other:?}"),
        };
        assert_eq!(
            received,
            Frame {
                jpeg: Bytes::from_static(JPEG),
                width: 10,
                height: 20,
            }
        );

        let trailing = h.close_stream(stream).await;
        assert!(trailing.is_empty());

        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        h.settle().await;
        assert!(h.drain_now().is_empty());

        assert_eq!(
            h.methods(),
            ["stream_start", "stream_stop", "input_release"]
        );
        let started = &h.calls()[0].1;
        assert_eq!(started["stream"], 1);
        assert_eq!(started["tab"], "7");
        assert_eq!(started["intervalMs"], 1000.0 / 30.0);
        assert_eq!(started["snapshotSpacing"], 10);
        assert_eq!(h.calls()[1].1, json!({"stream": 1}));
        assert_eq!(h.calls()[2].1, json!({"tab": "7"}));
    });
}

#[test]
fn opening_frame_buffered_before_stream_start_resolves_arrives_after_open_result() {
    local(async {
        let first_frame = encode_binary(
            &serde_json::to_vec(&jpeg_header(1, 640, 480)).unwrap(),
            JPEG,
        )
        .unwrap();
        let mut h = Harness::compositor(move |method, _| {
            (method == "stream_start").then(|| {
                Reply::SendThen(
                    vec![first_frame.clone()],
                    Box::new(Reply::Done(json!({"source": "compositor"}))),
                )
            })
        })
        .await;

        let ticket = h.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
        let (outcome, early_events) = h.finish(&ticket).await;
        outcome.unwrap();
        assert!(early_events.is_empty());

        let stream = StreamId::from(ticket.id());
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 640,
                    height: 480,
                },
            })
        );
        h.close_stream(stream).await;
    });
}

#[test]
fn the_stream_asks_for_the_source_and_records_the_one_that_runs() {
    local(async {
        let mut h = Harness::compositor(|method, _| {
            (method == "stream_start").then(|| Reply::Done(json!({"source": "snapshot"})))
        })
        .await;

        let stream = h.open_frames().await;
        assert_eq!(h.calls()[0].1["source"], "compositor");
        assert_eq!(
            h.adapter.handoff.borrow().sources.get(&tab()).copied(),
            Some(FrameSource::Snapshot)
        );
        h.close_stream(stream).await;
        assert!(h.adapter.handoff.borrow().sources.is_empty());
    });
}

#[test]
fn each_stream_gets_its_own_number() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        for _ in 0..2 {
            let stream = h.open_frames().await;
            h.close_stream(stream).await;
        }
        let ids: Vec<i64> = h
            .sent("stream_start")
            .into_iter()
            .map(|params| params["stream"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, [1, 2]);
    });
}

#[test]
fn an_aim_still_running_when_the_stream_ends_is_stopped() {
    local(async {
        let stop_asked = Latch::new();
        let aim_sent = Latch::new();
        let stop_for_answer = Rc::clone(&stop_asked);
        let sent_for_answer = Rc::clone(&aim_sent);
        let mut h = Harness::new(move |method, params| match method {
            "input_stop" => {
                stop_for_answer.set();
                Some(Reply::Done(json!({})))
            }
            "input_run" if params.get("stop").is_some() => {
                sent_for_answer.set();
                Some(Reply::Wait(
                    Rc::clone(&stop_for_answer),
                    Box::new(Reply::Done(json!({
                        "stopped": true,
                        "pointer": [350.0, 210.0],
                    }))),
                ))
            }
            _ => None,
        })
        .await;

        let stream = h.open_frames().await;
        h.forward(ForwardedInput::PointerAim(PointerAim {
            point: pt(40.0, 30.0),
        }))
        .await
        .unwrap();
        aim_sent.wait().await;
        h.close_stream(stream).await;

        assert!(h.methods().iter().any(|method| method == "input_stop"));
        assert!(h.adapter.handoff.borrow().aims.is_empty());
        assert_eq!(
            h.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(350.0, 210.0))
        );
    });
}

#[test]
fn held_input_is_released_even_when_stopping_fails() {
    local(async {
        let mut h = Harness::new(|method, _| {
            (method == "stream_stop").then_some(Reply::Fail("unexpected"))
        })
        .await;
        let stream = h.open_frames().await;
        h.close_stream(stream).await;

        assert_eq!(
            h.methods(),
            ["stream_start", "stream_stop", "input_release"]
        );
        assert!(h.adapter.handoff.borrow().active.is_empty());
    });
}

#[test]
fn a_stream_that_fails_to_start_keeps_no_handler() {
    local(async {
        let mut h = Harness::new(|method, _| {
            (method == "stream_start").then_some(Reply::Fail("unexpected"))
        })
        .await;
        let (outcome, _) = h.call(ops::StreamFramesOpen { tab_id: tab() }).await;
        assert!(outcome.is_err());
        assert!(h.adapter.handoff.borrow().active.is_empty());
        assert!(h.adapter.handoff.borrow().opening.is_empty());
    });
}

#[test]
fn cancelling_during_stream_open_stops_the_stream_and_emits_no_frames() {
    local(async {
        let started = Latch::new();
        let gate = Latch::new();
        let started_for_answer = Rc::clone(&started);
        let gate_for_answer = Rc::clone(&gate);
        let mut h = Harness::new(move |method, _| {
            if method == "stream_start" {
                started_for_answer.set();
                Some(Reply::Wait(
                    Rc::clone(&gate_for_answer),
                    Box::new(Reply::Done(json!({}))),
                ))
            } else {
                None
            }
        })
        .await;

        let ticket = h.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
        started.wait().await;
        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        h.settle().await;
        h.cancel(&ticket);
        let (outcome, events) = h.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::Cancelled));
        assert!(events.is_empty());
        assert_eq!(
            h.methods(),
            ["stream_start", "stream_stop", "input_release"]
        );
        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        h.settle().await;
        assert!(h.drain_now().is_empty());
    });
}

#[test]
fn tab_closed_and_channel_loss_end_streams_and_emit_nothing_after() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let stream = h.open_frames().await;
        h.push_event(&json!({"type": "event", "name": "tab_closed", "tab": "7"}));
        let first = h.next().await;
        let second = h.next().await;
        assert_eq!(
            first,
            FromAdapter::Event(Event::StreamEnded {
                stream,
                reason: StreamEndReason::TabClosed,
            })
        );
        assert_eq!(
            second,
            FromAdapter::Event(Event::PageClosed { tab_id: tab() })
        );
        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        h.settle().await;
        assert!(h.drain_now().is_empty());
        assert_eq!(h.close_stream(stream).await, Vec::new());

        h.adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Main, tab(), "8".to_owned());
        let second_stream = h.open_frames().await;
        h.drop_channel();
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: second_stream,
                reason: StreamEndReason::EngineStopped,
            })
        );
        h.settle().await;
        assert!(h.drain_now().is_empty());
    });
}

#[test]
fn pointer_input_lands_on_the_screen_point_the_viewer_shows() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let point = pt(40.5, 30.0);

        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: point.clone(),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerPress(PointerPress {
            point: point.clone(),
            button: PointerButton::Right,
            pressed: true,
            clicks: 1,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerPress(PointerPress {
            point: point.clone(),
            button: PointerButton::Right,
            pressed: false,
            clicks: 1,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::WheelTurn(WheelTurn {
            point,
            delta: pt(0.0, 120.0),
        }))
        .await
        .unwrap();

        assert_eq!(
            h.steps(),
            vec![
                json!({"kind": "move", "at": 0.0, "x": 140.5, "y": 70.0}),
                json!({"kind": "down", "at": 0.0, "x": 140.5, "y": 70.0, "button": 2}),
                json!({"kind": "up", "at": 0.0, "x": 140.5, "y": 70.0, "button": 2}),
                json!({"kind": "wheel", "at": 0.0, "x": 140.5, "y": 70.0, "dx": 0.0, "dy": 120.0}),
            ]
        );
        assert_eq!(h.sent("input_read").len(), 1);
        assert!(
            h.runs()
                .iter()
                .all(|run| run["hold"] == true && run["queue"] == true)
        );
        assert_eq!(
            h.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(140.5, 70.0))
        );
    });
}

#[test]
fn a_path_moves_through_every_point_at_its_offset_in_one_run() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerPath(PointerPath {
            points: vec![
                PathPoint {
                    point: pt(10.0, 20.0),
                    at_ms: f64_of(500.0),
                },
                PathPoint {
                    point: pt(11.0, 21.0),
                    at_ms: f64_of(504.0),
                },
                PathPoint {
                    point: pt(12.0, 22.0),
                    at_ms: f64_of(504.0),
                },
                PathPoint {
                    point: pt(950.0, 22.0),
                    at_ms: f64_of(508.5),
                },
            ],
        }))
        .await
        .unwrap();

        assert_eq!(h.runs().len(), 1);
        assert_eq!(
            h.steps(),
            vec![
                json!({"kind": "move", "at": 0.0, "x": 110.0, "y": 60.0}),
                json!({"kind": "move", "at": 4.0, "x": 111.0, "y": 61.0}),
                json!({"kind": "move", "at": 4.0, "x": 112.0, "y": 62.0}),
                json!({"kind": "move", "at": 8.5, "x": 899.0, "y": 62.0}),
            ]
        );
    });
}

#[test]
fn points_past_the_frame_edge_stay_inside_the_viewport() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(800.0, 600.0),
        }))
        .await
        .unwrap();
        let step = &h.steps()[0];
        assert_eq!(
            (step["x"].as_f64(), step["y"].as_f64()),
            (Some(899.0), Some(639.0))
        );
    });
}

#[test]
fn keys_go_down_and_up_as_the_person_presses_them() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        for (key, pressed) in [
            ("Shift", true),
            ("A", true),
            ("A", false),
            ("CapsLock", true),
            ("Shift", false),
        ] {
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed,
            }))
            .await
            .unwrap();
        }
        let steps = h.steps();
        let observed: Vec<(&str, &str, &str)> = steps
            .iter()
            .map(|step| {
                (
                    step["kind"].as_str().unwrap(),
                    step["key"].as_str().unwrap(),
                    step["code"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            observed,
            [
                ("keydown", "Shift", "ShiftLeft"),
                ("keydown", "A", "KeyA"),
                ("keyup", "A", "KeyA"),
                ("keydown", "CapsLock", "CapsLock"),
                ("keyup", "Shift", "ShiftLeft"),
            ]
        );
        assert_eq!(h.runs().len(), 5);
    });
}

#[test]
fn entered_text_is_typed_as_keys() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::TextEntry(TextEntry {
            text: "Hi é".to_owned(),
        }))
        .await
        .unwrap();
        let steps = h.steps();
        let downs: Vec<&str> = steps
            .iter()
            .filter(|step| step["kind"] == "keydown")
            .map(|step| step["key"].as_str().unwrap())
            .collect();
        assert_eq!(downs, ["Shift", "H", "i", " "]);
        let composed: Vec<&str> = steps
            .iter()
            .filter(|step| step["kind"] == "compose")
            .map(|step| step["text"].as_str().unwrap())
            .collect();
        assert_eq!(composed, ["é"]);
        assert!(steps.iter().all(|step| step["kind"] != "copy"));
    });
}

#[test]
fn pasted_text_is_typed_with_held_modifiers_lifted_then_restored() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Shift".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::TextEntry(TextEntry { text: "wq".into() }))
            .await
            .unwrap();
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Shift".into(),
            pressed: false,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: false,
        }))
        .await
        .unwrap();

        let observed: Vec<(String, String)> = h
            .steps()
            .into_iter()
            .map(|step| {
                (
                    step["kind"].as_str().unwrap().to_owned(),
                    step["key"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let expected: Vec<(String, String)> = [
            ("keydown", "Meta"),
            ("keydown", "Shift"),
            ("keyup", "Shift"),
            ("keyup", "Meta"),
            ("keydown", "w"),
            ("keyup", "w"),
            ("keydown", "q"),
            ("keyup", "q"),
            ("keydown", "Meta"),
            ("keydown", "Shift"),
            ("keyup", "Shift"),
            ("keyup", "Meta"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
        assert_eq!(observed, expected);
    });
}

#[test]
fn a_paste_reaches_the_tab_at_once_as_one_paste_with_no_keys() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let text = "first line\n\tsecond é";
        h.forward(ForwardedInput::PastedText(PastedText {
            text: text.to_owned(),
            chord: false,
        }))
        .await
        .unwrap();

        assert_eq!(h.methods(), ["input_run", "field_paste"]);
        assert_eq!(h.runs()[0]["steps"], json!([]));
        assert_eq!(
            h.calls().last().unwrap(),
            &("field_paste".to_owned(), json!({"tab": "7", "text": text}))
        );
    });
}

#[test]
fn a_paste_never_lands_while_a_forwarded_modifier_is_down() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PastedText(PastedText {
            text: "hunter2".into(),
            chord: false,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: false,
        }))
        .await
        .unwrap();

        assert_eq!(
            h.methods(),
            [
                "input_run",
                "input_run",
                "field_paste",
                "input_run",
                "input_run"
            ]
        );
        assert_eq!(
            h.run_keys(),
            vec![
                vec![("keydown".into(), Some("Meta".into()))],
                vec![("keyup".into(), Some("Meta".into()))],
                vec![("keydown".into(), Some("Meta".into()))],
                vec![("keyup".into(), Some("Meta".into()))],
            ]
        );
    });
}

#[test]
fn a_paste_nothing_took_fails_without_naming_the_text() {
    local(async {
        let mut refused = Harness::new(|method, _| {
            (method == "field_paste").then_some(Reply::Done(json!(false)))
        })
        .await;
        let error = refused
            .forward(ForwardedInput::PastedText(PastedText {
                text: "hunter2".into(),
                chord: false,
            }))
            .await
            .unwrap_err();
        assert_eq!(
            refused.methods().last().map(String::as_str),
            Some("field_paste")
        );
        assert!(!format!("{error:?}").contains("hunter2"));
        assert_eq!(
            error,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::InvalidTarget,
                detail: "nothing in the tab took the paste".into(),
            })
        );

        let mut failed = Harness::new(|method, _| {
            (method == "field_paste").then_some(Reply::Fail("unexpected"))
        })
        .await;
        let error = failed
            .forward(ForwardedInput::PastedText(PastedText {
                text: "hunter2".into(),
                chord: false,
            }))
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("hunter2"));
    });
}

#[test]
fn the_paste_chord_presses_the_tabs_own_v_on_its_held_command() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PastedText(PastedText {
            text: "hunter2".into(),
            chord: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: false,
        }))
        .await
        .unwrap();

        assert!(!h.methods().iter().any(|method| method == "field_paste"));
        assert_eq!(
            h.run_keys(),
            vec![
                vec![("keydown".into(), Some("Meta".into()))],
                vec![
                    ("copy".into(), Some("hunter2".into())),
                    ("keydown".into(), Some("v".into())),
                    ("keyup".into(), Some("v".into())),
                    ("clear".into(), None),
                ],
                vec![("keyup".into(), Some("Meta".into()))],
            ]
        );
    });
}

#[test]
fn the_paste_chord_lifts_other_modifiers_for_the_tabs_command_v() {
    local(async {
        for (held, lifted) in [
            (&["Control"][..], Some("Control")),
            (&["Meta", "Shift"][..], Some("Shift")),
            (&[][..], None),
        ] {
            let mut h = Harness::new(|_, _| None).await;
            for name in held {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*name).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::PastedText(PastedText {
                text: "hunter2".into(),
                chord: true,
            }))
            .await
            .unwrap();

            let mut expected: Vec<Vec<(String, Option<String>)>> = held
                .iter()
                .map(|name| vec![("keydown".into(), Some((*name).to_owned()))])
                .collect();
            let mut paste_run = Vec::new();
            if let Some(name) = lifted {
                paste_run.push(("keyup".into(), Some(name.to_owned())));
            }
            paste_run.push(("copy".into(), Some("hunter2".into())));
            if !held.contains(&"Meta") {
                paste_run.push(("keydown".into(), Some("Meta".into())));
            }
            paste_run.push(("keydown".into(), Some("v".into())));
            paste_run.push(("keyup".into(), Some("v".into())));
            if !held.contains(&"Meta") {
                paste_run.push(("keyup".into(), Some("Meta".into())));
            }
            paste_run.push(("clear".into(), None));
            expected.push(paste_run);
            if let Some(name) = lifted {
                expected.push(vec![("keydown".into(), Some(name.to_owned()))]);
            }
            assert_eq!(h.run_keys(), expected);
        }
    });
}

#[test]
fn a_paste_chord_nothing_took_fails_without_naming_the_text() {
    local(async {
        for reply in [json!({"pasted": false}), json!({"pasted": null})] {
            let mut h = Harness::new(move |method, _| {
                (method == "input_run").then(|| Reply::Done(reply.clone()))
            })
            .await;
            let error = h
                .forward(ForwardedInput::PastedText(PastedText {
                    text: "hunter2".into(),
                    chord: true,
                }))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                AdapterError::Failed(PlainFailure {
                    code: ErrorCode::InvalidTarget,
                    detail: "nothing in the tab took the paste".into(),
                })
            );
            assert!(!format!("{error:?}").contains("hunter2"));
        }
        let mut failing =
            Harness::new(|method, _| (method == "input_run").then_some(Reply::Fail("unexpected")))
                .await;
        let error = failing
            .forward(ForwardedInput::PastedText(PastedText {
                text: "hunter2".into(),
                chord: true,
            }))
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("hunter2"));
    });
}

#[test]
fn a_tap_a_paste_and_enter_reach_the_tab_in_that_order() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: pt(20.0, 30.0),
            button: PointerButton::Left,
            clicks: 1,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PastedText(PastedText {
            text: "hunter2".into(),
            chord: false,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyStroke(KeyStroke {
            key: "Enter".into(),
            count: 1,
        }))
        .await
        .unwrap();

        let methods: Vec<String> = h
            .methods()
            .into_iter()
            .filter(|method| method != "input_read")
            .collect();
        assert_eq!(
            methods,
            ["input_run", "input_run", "field_paste", "input_run"]
        );
        let runs = h.runs();
        let tap_non_moves: Vec<&str> = runs[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["kind"].as_str().unwrap())
            .filter(|kind| *kind != "move")
            .collect();
        assert_eq!(tap_non_moves, ["down", "up"]);
        assert_eq!(runs[1]["steps"], json!([]));
        let enter: Vec<(&str, &str)> = runs[2]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| {
                (
                    step["kind"].as_str().unwrap(),
                    step["key"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(enter, [("keydown", "Enter"), ("keyup", "Enter")]);
    });
}

#[test]
fn a_fill_reaches_the_tab_as_one_call_with_only_its_values() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::FilledLogin(FilledLogin {
            username: Some("ada@example.com".into()),
            password: Some("hunter2".into()),
            code: None,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::FilledLogin(FilledLogin {
            username: None,
            password: Some("hunter3".into()),
            code: None,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::FilledLogin(FilledLogin {
            username: None,
            password: None,
            code: Some("482193".into()),
        }))
        .await
        .unwrap();

        assert_eq!(
            h.methods(),
            ["input_run", "field_fill", "field_fill", "field_fill"]
        );
        assert_eq!(
            h.sent("field_fill"),
            vec![
                json!({"tab": "7", "username": "ada@example.com", "password": "hunter2"}),
                json!({"tab": "7", "password": "hunter3"}),
                json!({"tab": "7", "code": "482193"}),
            ]
        );
    });
}

#[test]
fn a_tap_a_fill_and_enter_reach_the_tab_in_that_order() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: pt(20.0, 30.0),
            button: PointerButton::Left,
            clicks: 1,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::FilledLogin(FilledLogin {
            username: Some("ada".into()),
            password: Some("hunter2".into()),
            code: None,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::KeyStroke(KeyStroke {
            key: "Enter".into(),
            count: 1,
        }))
        .await
        .unwrap();

        let methods: Vec<String> = h
            .methods()
            .into_iter()
            .filter(|method| method != "input_read")
            .collect();
        assert_eq!(methods, ["input_run", "field_fill", "input_run"]);
    });
}

#[test]
fn a_browser_shortcut_from_the_viewer_never_reaches_the_tab() {
    local(async {
        for (modifiers, key) in [
            (&["Meta"][..], "w"),
            (&["Meta"][..], "q"),
            (&["Meta"][..], "l"),
            (&["Control"][..], "w"),
            (&["Control"][..], "Tab"),
            (&["Meta", "Shift"][..], "A"),
        ] {
            let mut h = Harness::new(|_, _| None).await;
            for modifier in modifiers {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*modifier).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: true,
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: false,
            }))
            .await
            .unwrap();
            let sent: Vec<String> = h
                .steps()
                .into_iter()
                .map(|step| step["key"].as_str().unwrap().to_owned())
                .collect();
            let expected: Vec<String> = modifiers.iter().map(|m| (*m).to_owned()).collect();
            assert_eq!(sent, expected);
        }
    });
}

#[test]
fn editing_chords_and_alt_graph_characters_reach_the_tab() {
    local(async {
        for (modifiers, key) in [
            (&["Meta"][..], "a"),
            (&["Meta"][..], "z"),
            (&["Meta", "Shift"][..], "Z"),
            (&["Control", "Alt"][..], "@"),
            (&["Alt"][..], "@"),
        ] {
            let mut h = Harness::new(|_, _| None).await;
            for modifier in modifiers {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*modifier).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: true,
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: false,
            }))
            .await
            .unwrap();
            let sent: Vec<String> = h
                .steps()
                .into_iter()
                .map(|step| step["key"].as_str().unwrap().to_owned())
                .collect();
            let mut expected: Vec<String> = modifiers.iter().map(|m| (*m).to_owned()).collect();
            expected.push(key.to_owned());
            expected.push(key.to_owned());
            assert_eq!(sent, expected);
        }
    });
}

#[test]
fn a_key_released_after_its_shift_still_comes_up() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        for (key, pressed) in [
            ("Shift", true),
            ("A", true),
            ("Shift", false),
            ("a", false),
            ("Enter", false),
        ] {
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed,
            }))
            .await
            .unwrap();
        }
        let key_a: Vec<(String, String)> = h
            .steps()
            .into_iter()
            .filter(|step| step["code"] == "KeyA")
            .map(|step| {
                (
                    step["kind"].as_str().unwrap().to_owned(),
                    step["code"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            key_a,
            [
                ("keydown".to_owned(), "KeyA".to_owned()),
                ("keyup".to_owned(), "KeyA".to_owned()),
            ]
        );
        assert!(h.steps().iter().all(|step| step["key"] != "Enter"));
    });
}

#[test]
fn a_new_stream_starts_with_no_keys_held() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let s1 = h.open_frames().await;
        h.forward(ForwardedInput::KeyPress(KeyPress {
            key: "Meta".into(),
            pressed: true,
        }))
        .await
        .unwrap();
        h.close_stream(s1).await;

        let s2 = h.open_frames().await;
        h.forward(ForwardedInput::TextEntry(TextEntry { text: "w".into() }))
            .await
            .unwrap();
        h.close_stream(s2).await;

        let observed: Vec<(String, String)> = h
            .steps()
            .into_iter()
            .map(|step| {
                (
                    step["kind"].as_str().unwrap().to_owned(),
                    step["key"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            observed,
            [
                ("keydown".to_owned(), "Meta".to_owned()),
                ("keydown".to_owned(), "w".to_owned()),
                ("keyup".to_owned(), "w".to_owned()),
            ]
        );
    });
}

#[test]
fn long_text_is_typed_in_runs_that_fit_the_deadline() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let text = "a".repeat(400);
        let ticket = h.send(
            ops::ForwardInput {
                tab_id: tab(),
                event: ForwardedInput::TextEntry(TextEntry { text: text.clone() }),
            },
            5_000,
        );
        let (outcome, _) = h.finish(&ticket).await;
        outcome.unwrap();

        let runs = h.runs();
        assert!(runs.len() > 1);
        let keydowns = h
            .steps()
            .into_iter()
            .filter(|step| step["kind"] == "keydown")
            .count();
        assert_eq!(keydowns, text.len());
        for run in runs {
            let steps = run["steps"].as_array().unwrap();
            let last_at = steps.last().unwrap()["at"].as_f64().unwrap();
            let mut plan = Plan::new();
            plan.wait(last_at / 1000.0);
            assert!(admitted_ms(&plan) < 5_000.0);
        }
    });
}

#[test]
fn a_failed_run_recovers_the_pointer_and_raises() {
    local(async {
        let mut h =
            Harness::new(|method, _| (method == "input_run").then_some(Reply::Fail("unexpected")))
                .await;
        let error = h
            .forward(ForwardedInput::KeyPress(KeyPress {
                key: "Enter".into(),
                pressed: true,
            }))
            .await
            .unwrap_err();
        assert!(matches!(error, AdapterError::DriverFailure(_)));
        assert_eq!(h.methods(), ["input_run", "input_pointer"]);
    });
}

#[test]
fn linux_the_viewers_command_key_reaches_the_tab_as_control() {
    local(async {
        let mut h = Harness::with(Editing::Linux, FrameSource::Snapshot, |_, _| None).await;
        for (key, pressed) in [("Meta", true), ("a", true), ("a", false), ("Meta", false)] {
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed,
            }))
            .await
            .unwrap();
        }
        assert_eq!(
            h.run_keys(),
            vec![
                vec![("keydown".into(), Some("Control".into()))],
                vec![("keydown".into(), Some("a".into()))],
                vec![("keyup".into(), Some("a".into()))],
                vec![("keyup".into(), Some("Control".into()))],
            ]
        );
    });
}

#[test]
fn linux_editing_chords_from_either_command_key_reach_the_tab() {
    local(async {
        for (modifiers, key) in [
            (&["Meta"][..], "z"),
            (&["Control"][..], "a"),
            (&["Meta", "Shift"][..], "Z"),
            (&["Control", "Alt"][..], "@"),
        ] {
            let mut h = Harness::with(Editing::Linux, FrameSource::Snapshot, |_, _| None).await;
            for modifier in modifiers {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*modifier).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: true,
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: false,
            }))
            .await
            .unwrap();
            let sent: Vec<String> = h
                .steps()
                .into_iter()
                .map(|step| step["key"].as_str().unwrap().to_owned())
                .collect();
            let mut expected: Vec<String> = modifiers
                .iter()
                .map(|m| if *m == "Meta" { "Control" } else { *m }.to_owned())
                .collect();
            expected.push(key.to_owned());
            expected.push(key.to_owned());
            assert_eq!(sent, expected);
        }
    });
}

#[test]
fn linux_browser_shortcut_from_the_viewer_never_reaches_the_tab() {
    local(async {
        for (modifiers, key) in [
            (&["Meta"][..], "w"),
            (&["Control"][..], "w"),
            (&["Control"][..], "l"),
            (&["Control"][..], "Tab"),
        ] {
            let mut h = Harness::with(Editing::Linux, FrameSource::Snapshot, |_, _| None).await;
            for modifier in modifiers {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*modifier).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: true,
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::KeyPress(KeyPress {
                key: key.to_owned(),
                pressed: false,
            }))
            .await
            .unwrap();
            assert!(h.steps().iter().all(|step| step["key"] != key));
        }
    });
}

#[test]
fn linux_paste_chord_presses_control_v_whichever_command_is_held() {
    local(async {
        for held in [&["Meta"][..], &["Control"][..], &[][..]] {
            let mut h = Harness::with(Editing::Linux, FrameSource::Snapshot, |_, _| None).await;
            for name in held {
                h.forward(ForwardedInput::KeyPress(KeyPress {
                    key: (*name).to_owned(),
                    pressed: true,
                }))
                .await
                .unwrap();
            }
            h.forward(ForwardedInput::PastedText(PastedText {
                text: "hunter2".into(),
                chord: true,
            }))
            .await
            .unwrap();
            let mut expected: Vec<Vec<(String, Option<String>)>> = held
                .iter()
                .map(|_| vec![("keydown".into(), Some("Control".into()))])
                .collect();
            let mut paste_run = vec![("copy".into(), Some("hunter2".into()))];
            if held.is_empty() {
                paste_run.push(("keydown".into(), Some("Control".into())));
            }
            paste_run.push(("keydown".into(), Some("v".into())));
            paste_run.push(("keyup".into(), Some("v".into())));
            if held.is_empty() {
                paste_run.push(("keyup".into(), Some("Control".into())));
            }
            paste_run.push(("clear".into(), None));
            expected.push(paste_run);
            assert_eq!(h.run_keys(), expected);
        }
    });
}

#[test]
fn the_room_names_the_normal_window_its_chrome_and_the_screen() {
    let parse = |text: &str| window_room_of(&WireJson::parse(text).unwrap());
    let valid = r#"{"normal":{"width":1440,"height":824},"chrome":{"width":0,"height":85},"available_height":824}"#;
    assert_eq!(
        parse(valid),
        Some(WindowRoom {
            normal: WindowSize {
                width: 1440,
                height: 824,
            },
            chrome: WindowSize {
                width: 0,
                height: 85,
            },
            available_height: 824,
        })
    );
    for broken in [
        "null",
        r#"{"normal":{"width":1440},"chrome":{"width":0,"height":85},"available_height":824}"#,
        r#"{"normal":{"width":1440,"height":824},"chrome":{"width":-1,"height":85},"available_height":824}"#,
        r#"{"normal":{"width":1440,"height":824},"chrome":{"width":0,"height":85},"available_height":true}"#,
    ] {
        assert_eq!(parse(broken), None, "{broken}");
    }
}

#[test]
fn the_room_is_read_from_the_tab_window() {
    local(async {
        let mut h = Harness::new(|method, _| {
            (method == "window_room").then(|| {
                Reply::Done(json!({
                    "normal": {"width": 1440, "height": 824},
                    "chrome": {"width": 0, "height": 85},
                    "available_height": 824,
                }))
            })
        })
        .await;
        let (outcome, _) = h.call(ops::WindowRoom { tab_id: tab() }).await;
        let room = outcome.unwrap().unwrap();
        assert_eq!(
            room.normal,
            WindowSize {
                width: 1440,
                height: 824,
            }
        );
        assert_eq!(h.calls(), vec![("window_room".into(), json!({"tab": "7"}))]);
    });
}

#[test]
fn sizing_waits_for_the_page_to_show_the_new_viewport() {
    local_paused(async {
        let viewports = Rc::new(RefCell::new(VecDeque::from([
            viewport(1440, 739),
            viewport(1440, 739),
            viewport(600, 795),
        ])));
        let views_for_answer = Rc::clone(&viewports);
        let mut h = Harness::new(move |method, _| match method {
            "window_size" => Some(Reply::Done(json!({"width": 600, "height": 795}))),
            "input_read" => {
                let mut list = views_for_answer.borrow_mut();
                let next = if list.len() > 1 {
                    list.pop_front().unwrap()
                } else {
                    list.front().unwrap().clone()
                };
                Some(Reply::Done(json!({"value": next})))
            }
            _ => None,
        })
        .await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(10.0, 10.0),
        }))
        .await
        .unwrap();
        h.log.borrow_mut().clear();
        *viewports.borrow_mut() =
            VecDeque::from([viewport(1440, 739), viewport(1440, 739), viewport(600, 795)]);
        h.adapter.input.borrow_mut().forget(&tab());

        let (outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: tab(),
                size: Some(WindowSize {
                    width: 600,
                    height: 880,
                }),
            })
            .await;
        outcome.unwrap();

        assert_eq!(
            h.calls()[0],
            (
                "window_size".into(),
                json!({"tab": "7", "width": 600, "height": 880})
            )
        );
        assert_eq!(
            h.methods(),
            ["window_size", "input_read", "input_read", "input_read"]
        );
        assert!(!h.adapter.handoff.borrow().views.contains_key(&tab()));
    });
}

#[test]
fn restoring_asks_for_the_normal_window() {
    local(async {
        let mut h = Harness::new(|method, _| match method {
            "window_size" => Some(Reply::Done(json!({"width": 1440, "height": 739}))),
            "input_read" => Some(Reply::Done(json!({"value": viewport(1440, 739)}))),
            _ => None,
        })
        .await;
        let (outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: tab(),
                size: None,
            })
            .await;
        outcome.unwrap();
        assert_eq!(h.calls()[0], ("window_size".into(), json!({"tab": "7"})));
    });
}

#[test]
fn the_next_input_maps_onto_the_resized_viewport() {
    local(async {
        let current = Rc::new(RefCell::new(viewport(1440, 739)));
        let current_for_answer = Rc::clone(&current);
        let mut h = Harness::new(move |method, _| match method {
            "window_size" => Some(Reply::Done(json!({"width": 600, "height": 795}))),
            "input_read" => Some(Reply::Done(
                json!({"value": current_for_answer.borrow().clone()}),
            )),
            _ => None,
        })
        .await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(1000.0, 500.0),
        }))
        .await
        .unwrap();
        *current.borrow_mut() = viewport(600, 795);
        let (outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: tab(),
                size: Some(WindowSize {
                    width: 600,
                    height: 880,
                }),
            })
            .await;
        outcome.unwrap();
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(1000.0, 500.0),
        }))
        .await
        .unwrap();

        let moves: Vec<Value> = h
            .steps()
            .into_iter()
            .filter(|step| step["kind"] == "move")
            .collect();
        assert_eq!(
            (moves[0]["x"].as_f64(), moves[0]["y"].as_f64()),
            (Some(1100.0), Some(540.0))
        );
        assert_eq!(
            (
                moves.last().unwrap()["x"].as_f64(),
                moves.last().unwrap()["y"].as_f64()
            ),
            (Some(699.0), Some(540.0))
        );
    });
}

#[test]
fn a_pointer_left_outside_the_smaller_viewport_moves_inside() {
    local(async {
        let mut h = Harness::new(|method, _| match method {
            "window_size" => Some(Reply::Done(json!({"width": 600, "height": 795}))),
            "input_read" => Some(Reply::Done(json!({"value": viewport(600, 795)}))),
            _ => None,
        })
        .await;
        h.adapter
            .input
            .borrow_mut()
            .set_pointer(tab(), Point::new(1300.0, 700.0));
        let (outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: tab(),
                size: Some(WindowSize {
                    width: 600,
                    height: 880,
                }),
            })
            .await;
        outcome.unwrap();
        assert_eq!(
            h.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(699.0, 700.0))
        );
    });
}

#[test]
fn a_page_that_never_shows_the_size_stops_the_wait() {
    local_paused(async {
        let mut h = Harness::new(|method, _| match method {
            "window_size" => Some(Reply::Done(json!({"width": 600, "height": 795}))),
            "input_read" => Some(Reply::Done(json!({"value": viewport(1440, 739)}))),
            _ => None,
        })
        .await;
        let (outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: tab(),
                size: Some(WindowSize {
                    width: 600,
                    height: 880,
                }),
            })
            .await;
        outcome.unwrap();
        assert!(h.sent("input_read").len() > 1);
    });
}

#[test]
fn a_tap_glides_to_its_point_then_presses_and_releases() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: pt(40.5, 30.0),
            button: PointerButton::Left,
            clicks: 1,
        }))
        .await
        .unwrap();

        let steps = h.steps();
        let kinds: Vec<&str> = steps
            .iter()
            .map(|step| step["kind"].as_str().unwrap())
            .collect();
        assert_eq!(&kinds[kinds.len() - 2..], ["down", "up"]);
        let moves = kinds.iter().filter(|kind| **kind == "move").count();
        assert!(moves > 1);
        assert_eq!(moves, kinds.len() - 2);
        let glide_end = &steps[steps.len() - 3];
        let down = &steps[steps.len() - 2];
        let up = &steps[steps.len() - 1];
        for step in [glide_end, down, up] {
            assert_eq!(
                (step["x"].as_f64(), step["y"].as_f64()),
                (Some(140.5), Some(70.0))
            );
        }
        assert_eq!(
            (down["button"].as_i64(), up["button"].as_i64()),
            (Some(0), Some(0))
        );
        assert!(down["at"].as_f64().unwrap() > glide_end["at"].as_f64().unwrap());
        assert!(up["at"].as_f64().unwrap() > down["at"].as_f64().unwrap());
    });
}

#[test]
fn an_aim_glides_to_its_point_without_pressing_and_aim_at_pointer_sends_nothing() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerAim(PointerAim {
            point: pt(40.5, 30.0),
        }))
        .await
        .unwrap();
        h.settle().await;

        let steps = h.runs()[1]["steps"].as_array().unwrap().clone();
        assert!(steps.len() > 1);
        assert!(steps.iter().all(|step| step["kind"] == "move"));
        assert_eq!(
            (
                steps.last().unwrap()["x"].as_f64(),
                steps.last().unwrap()["y"].as_f64()
            ),
            (Some(140.5), Some(70.0))
        );
        assert_eq!(
            h.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(140.5, 70.0))
        );

        let before = h.runs().len();
        h.forward(ForwardedInput::PointerAim(PointerAim {
            point: pt(40.5, 30.0),
        }))
        .await
        .unwrap();
        h.settle().await;
        assert_eq!(h.runs().len(), before);
    });
}

#[test]
fn a_tap_after_its_aim_presses_without_gliding_again() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let point = pt(40.5, 30.0);
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerAim(PointerAim {
            point: point.clone(),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point,
            button: PointerButton::Left,
            clicks: 1,
        }))
        .await
        .unwrap();

        assert!(!h.methods().iter().any(|method| method == "input_stop"));
        let aim = &h.runs()[1];
        let tap = &h.runs()[2];
        assert!(aim.get("stop").is_some());
        assert!(tap.get("stop").is_none());
        let steps = tap["steps"].as_array().unwrap();
        assert_eq!(
            (steps[0]["kind"].as_str(), steps[1]["kind"].as_str()),
            (Some("down"), Some("up"))
        );
        assert_eq!(
            (steps[0]["x"].as_f64(), steps[0]["y"].as_f64()),
            (Some(140.5), Some(70.0))
        );
        assert!(steps[0]["at"].as_f64().unwrap() > 0.0);
        assert_eq!(
            h.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(140.5, 70.0))
        );
    });
}

#[test]
fn a_viewer_tap_and_pan_settle_briefly_before_acting() {
    local(async {
        let low = VIEWER_SETTLE_SECONDS.0 * 1000.0;
        let high = VIEWER_SETTLE_SECONDS.1 * 1000.0;
        for seed in 0..40u64 {
            let mut h = Harness::new(|_, _| None).await;
            *h.adapter.input.borrow_mut() = InputState::with_draws(Box::new(Seeded(seed + 1)));
            h.forward(ForwardedInput::PointerMove(PointerMove {
                point: pt(300.0, 200.0),
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::PointerTap(PointerTap {
                point: pt(300.0, 200.0),
                button: PointerButton::Left,
                clicks: 1,
            }))
            .await
            .unwrap();
            let down = &h.runs()[1]["steps"][0];
            assert_eq!(down["kind"], "down");
            let at = down["at"].as_f64().unwrap();
            assert!(
                at >= low && at <= high,
                "seed {seed}: {at} not in [{low}, {high}]"
            );

            h.forward(ForwardedInput::PanGesture(PanGesture {
                point: pt(40.0, 30.0),
                phase: PanPhase::Begin,
                delta: pt(0.0, 0.0),
            }))
            .await
            .unwrap();
            let runs = h.runs();
            let steps = runs[2]["steps"].as_array().unwrap();
            let glide_end = &steps[steps.len() - 2];
            let pan = &steps[steps.len() - 1];
            assert_eq!(
                (glide_end["kind"].as_str(), pan["kind"].as_str()),
                (Some("move"), Some("pan"))
            );
            let settle = pan["at"].as_f64().unwrap() - glide_end["at"].as_f64().unwrap();
            assert!(settle >= low, "seed {seed}: settle {settle} below {low}");
        }
    });
}

#[test]
fn a_double_tap_presses_again_where_the_first_tap_left_off() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let point = pt(40.5, 30.0);
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: point.clone(),
            button: PointerButton::Left,
            clicks: 1,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: point.clone(),
            button: PointerButton::Left,
            clicks: 2,
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point,
            button: PointerButton::Right,
            clicks: 2,
        }))
        .await
        .unwrap();

        let runs = h.runs();
        let second_kinds: Vec<&str> = runs[1]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["kind"].as_str().unwrap())
            .collect();
        assert_eq!(second_kinds, ["down", "up"]);
        let third_buttons: Vec<i64> = runs[2]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["button"].as_i64().unwrap())
            .collect();
        assert_eq!(third_buttons, [2, 2]);
    });
}

#[test]
fn pan_reaches_or_anchors_at_pointer_and_stops_running_aim() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let point = pt(40.0, 30.0);
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        h.pan(point.clone(), 1).await;

        let runs = h.runs();
        let begin = runs[1]["steps"].as_array().unwrap();
        assert_eq!(begin.last().unwrap()["kind"], "pan");
        assert!(begin.iter().filter(|s| s["kind"] == "move").count() > 1);
        assert_eq!(
            (
                begin[begin.len() - 2]["x"].as_f64(),
                begin[begin.len() - 2]["y"].as_f64()
            ),
            (Some(140.0), Some(70.0))
        );
        let update = &runs[2]["steps"][0];
        let end = &runs[3]["steps"][0];
        assert_eq!(
            (
                update["phase"].as_str(),
                update["x"].as_f64(),
                update["y"].as_f64(),
                update["dx"].as_f64(),
                update["dy"].as_f64()
            ),
            (
                Some("update"),
                Some(140.0),
                Some(70.0),
                Some(-4.0),
                Some(120.0)
            )
        );
        assert_eq!(
            (
                end["phase"].as_str(),
                end["x"].as_f64(),
                end["y"].as_f64(),
                end["dx"].as_f64(),
                end["dy"].as_f64()
            ),
            (Some("end"), Some(140.0), Some(70.0), Some(0.0), Some(0.0))
        );

        let mut under = Harness::new(|_, _| None).await;
        under
            .forward(ForwardedInput::PointerMove(PointerMove {
                point: point.clone(),
            }))
            .await
            .unwrap();
        under
            .forward(ForwardedInput::PanGesture(PanGesture {
                point: point.clone(),
                phase: PanPhase::Begin,
                delta: pt(0.0, 0.0),
            }))
            .await
            .unwrap();
        assert_eq!(
            under.runs()[1]["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["pan"]
        );

        let alike = Rc::new(RefCell::new(true));
        let alike_for_answer = Rc::clone(&alike);
        let mut anchored = Harness::new(move |method, _| {
            (method == "pan_alike").then(|| Reply::Done(json!(*alike_for_answer.borrow())))
        })
        .await;
        anchored
            .forward(ForwardedInput::PointerMove(PointerMove {
                point: pt(300.0, 200.0),
            }))
            .await
            .unwrap();
        anchored.pan(pt(40.0, 30.0), 2).await;
        assert_eq!(
            anchored.sent("pan_alike"),
            vec![json!({"tab": "7", "pointer": [300.0, 200.0], "finger": [40.0, 30.0]})]
        );
        let pan_runs: Vec<Value> = anchored.runs().into_iter().skip(1).collect();
        assert!(
            pan_runs
                .iter()
                .all(|run| run["steps"].as_array().unwrap().len() == 1
                    && run["steps"][0]["x"] == 400.0
                    && run["steps"][0]["y"] == 240.0)
        );
        assert_eq!(pan_runs[0]["steps"][0]["at"], 0.0);
        assert_eq!(
            anchored.adapter.input.borrow().pointer(&tab()),
            Some(Point::new(400.0, 240.0))
        );

        *alike.borrow_mut() = false;
        anchored.pan(pt(60.0, 50.0), 1).await;
        assert_eq!(anchored.sent("pan_alike").len(), 2);
        let second_begin = anchored.runs()[5]["steps"].as_array().unwrap().clone();
        assert!(second_begin.iter().filter(|s| s["kind"] == "move").count() > 1);
        assert_eq!(second_begin.last().unwrap()["x"], 160.0);
        assert_eq!(second_begin.last().unwrap()["y"], 90.0);

        let mut query_fails =
            Harness::new(|method, _| (method == "pan_alike").then_some(Reply::Fail("unexpected")))
                .await;
        query_fails
            .forward(ForwardedInput::PointerMove(PointerMove {
                point: pt(300.0, 200.0),
            }))
            .await
            .unwrap();
        query_fails.pan(pt(40.0, 30.0), 0).await;
        let begin = query_fails.runs()[1]["steps"].as_array().unwrap().clone();
        assert!(begin.iter().filter(|s| s["kind"] == "move").count() > 1);
        assert_eq!(
            (
                begin.last().unwrap()["x"].as_f64(),
                begin.last().unwrap()["y"].as_f64()
            ),
            (Some(140.0), Some(70.0))
        );

        let mut no_pointer =
            Harness::new(|method, _| (method == "pan_alike").then_some(Reply::Done(json!(true))))
                .await;
        no_pointer.pan(pt(40.0, 30.0), 1).await;
        assert!(no_pointer.sent("pan_alike").is_empty());
        assert!(
            no_pointer
                .steps()
                .iter()
                .all(|s| s["kind"] == "pan" && s["x"] == 140.0 && s["y"] == 70.0)
        );
    });
}

#[test]
fn pan_beginning_during_aim_stops_it_and_uses_stopped_pointer() {
    local(async {
        for (alike, stopped) in [
            (true, [350.0, 210.0]),
            (false, [350.0, 210.0]),
            (false, [400.0, 240.0]),
        ] {
            let stop_asked = Latch::new();
            let aim_sent = Latch::new();
            let stop_for_answer = Rc::clone(&stop_asked);
            let sent_for_answer = Rc::clone(&aim_sent);
            let mut h = Harness::new(move |method, params| match method {
                "pan_alike" => Some(Reply::Done(json!(alike))),
                "input_stop" => {
                    stop_for_answer.set();
                    Some(Reply::Done(json!({})))
                }
                "input_run" if params.get("stop").is_some() => {
                    sent_for_answer.set();
                    Some(Reply::Wait(
                        Rc::clone(&stop_for_answer),
                        Box::new(Reply::Done(json!({
                            "stopped": true,
                            "pointer": stopped,
                        }))),
                    ))
                }
                _ => None,
            })
            .await;

            h.forward(ForwardedInput::PointerMove(PointerMove {
                point: pt(300.0, 200.0),
            }))
            .await
            .unwrap();
            h.forward(ForwardedInput::PointerAim(PointerAim {
                point: pt(40.0, 30.0),
            }))
            .await
            .unwrap();
            aim_sent.wait().await;
            h.pan(pt(40.0, 30.0), 1).await;

            let aim_token = h.runs()[1]["stop"].clone();
            assert!(
                h.calls()
                    .contains(&("input_stop".into(), json!({"token": aim_token})))
            );
            assert_eq!(
                h.sent("pan_alike")[0]["pointer"],
                json!([stopped[0] - 100.0, stopped[1] - 40.0])
            );
            if alike {
                for run in h.runs().into_iter().skip(2) {
                    let step = &run["steps"][0];
                    assert_eq!(
                        (
                            step["kind"].as_str(),
                            step["x"].as_f64(),
                            step["y"].as_f64()
                        ),
                        (Some("pan"), Some(350.0), Some(210.0))
                    );
                }
            } else if stopped == [350.0, 210.0] {
                let begin = h.runs()[2]["steps"].as_array().unwrap().clone();
                assert!(begin.iter().filter(|s| s["kind"] == "move").count() > 1);
                let first_x = begin[0]["x"].as_f64().unwrap();
                let first_y = begin[0]["y"].as_f64().unwrap();
                assert!(
                    (first_x - 350.0).hypot(first_y - 210.0)
                        < (first_x - 400.0).hypot(first_y - 240.0)
                );
            }
        }
    });
}

#[test]
fn an_aim_still_waiting_for_input_when_a_pan_begins_never_runs() {
    local(async {
        let stop_asked = Latch::new();
        let stop_for_answer = Rc::clone(&stop_asked);
        let mut h = Harness::new(move |method, _| match method {
            "pan_alike" => Some(Reply::Done(json!(true))),
            "input_stop" => {
                stop_for_answer.set();
                Some(Reply::Done(json!({})))
            }
            _ => None,
        })
        .await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        let adapter = Rc::clone(&h.adapter);
        let held = adapter.input_gate.lock().await;
        h.forward(ForwardedInput::PointerAim(PointerAim {
            point: pt(40.0, 30.0),
        }))
        .await
        .unwrap();
        let ticket = h.send(
            ops::ForwardInput {
                tab_id: tab(),
                event: ForwardedInput::PanGesture(PanGesture {
                    point: pt(40.0, 30.0),
                    phase: PanPhase::Begin,
                    delta: pt(0.0, 0.0),
                }),
            },
            30_000,
        );
        stop_asked.wait().await;
        drop(held);
        let (outcome, _) = h.finish(&ticket).await;
        outcome.unwrap();

        assert!(h.runs().iter().all(|run| run.get("stop").is_none()));
        let last = h.steps().pop().unwrap();
        assert_eq!(
            (
                last["kind"].as_str(),
                last["x"].as_f64(),
                last["y"].as_f64()
            ),
            (Some("pan"), Some(400.0), Some(240.0))
        );
    });
}

#[test]
fn key_stroke_press_away_and_focused_field() {
    local(async {
        let field = Rc::new(RefCell::new(json!({
            "password": true,
            "rect": [1, 2, 3, 4],
            "caret": null,
            "login": "current-password",
            "paired": true,
        })));
        let field_for_answer = Rc::clone(&field);
        let mut h = Harness::new(move |method, _| {
            (method == "field_focused").then(|| Reply::Done(field_for_answer.borrow().clone()))
        })
        .await;

        h.forward(ForwardedInput::KeyStroke(KeyStroke {
            key: "Backspace".into(),
            count: 3,
        }))
        .await
        .unwrap();
        let steps = h.steps();
        let keys: Vec<(&str, &str)> = steps
            .iter()
            .filter(|s| matches!(s["kind"].as_str(), Some("keydown" | "keyup")))
            .map(|s| (s["kind"].as_str().unwrap(), s["key"].as_str().unwrap()))
            .collect();
        assert_eq!(
            keys,
            [
                ("keydown", "Backspace"),
                ("keyup", "Backspace"),
                ("keydown", "Backspace"),
                ("keyup", "Backspace"),
                ("keydown", "Backspace"),
                ("keyup", "Backspace"),
            ]
        );

        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerPress(PointerPress {
            point: pt(40.0, 30.0),
            button: PointerButton::Left,
            pressed: true,
            clicks: 1,
        }))
        .await
        .unwrap();
        let press_steps = h.runs().last().unwrap()["steps"]
            .as_array()
            .unwrap()
            .clone();
        assert!(press_steps.iter().filter(|s| s["kind"] == "move").count() > 1);
        assert_eq!(press_steps.last().unwrap()["kind"], "down");
        let settle = press_steps.last().unwrap()["at"].as_f64().unwrap()
            - press_steps[press_steps.len() - 2]["at"].as_f64().unwrap();
        assert!(settle >= SETTLE_DELAY_SECONDS.0 * 1000.0);

        let (outcome, _) = h.call(ops::FocusedField { tab_id: tab() }).await;
        assert_eq!(
            outcome.unwrap(),
            FocusedField {
                editable: true,
                password: true,
                r#box: Some(Bounds {
                    x: f64_of(1.0),
                    y: f64_of(2.0),
                    width: f64_of(3.0),
                    height: f64_of(4.0),
                }),
                caret: None,
                login: LoginRole::CurrentPassword,
                paired: true,
            }
        );

        *field.borrow_mut() = json!({"password": false, "rect": [1, 2, 3, 4], "caret": null});
        let (outcome, _) = h.call(ops::FocusedField { tab_id: tab() }).await;
        assert_eq!(
            outcome.unwrap(),
            FocusedField {
                editable: true,
                password: false,
                r#box: Some(Bounds {
                    x: f64_of(1.0),
                    y: f64_of(2.0),
                    width: f64_of(3.0),
                    height: f64_of(4.0),
                }),
                caret: None,
                login: LoginRole::None,
                paired: false,
            }
        );

        *field.borrow_mut() = Value::Null;
        let (outcome, _) = h.call(ops::FocusedField { tab_id: tab() }).await;
        assert_eq!(
            outcome.unwrap(),
            FocusedField {
                editable: false,
                password: false,
                r#box: None,
                caret: None,
                login: LoginRole::None,
                paired: false,
            }
        );
    });
}

#[test]
fn encoded_stream_lifecycle_controls_and_validations() {
    local(async {
        let mut h = Harness::compositor(|_, _| None).await;
        let ticket = h.send(
            ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: Some(2_000_000),
                max_fps: None,
                width: None,
                height: None,
            },
            30_000,
        );
        let (outcome, _) = h.finish(&ticket).await;
        outcome.unwrap();
        let stream = StreamId::from(ticket.id());

        h.push_binary(&unit_header(1, 7, true), ANNEX_B);
        h.push_binary(&still_header(1, 7), PNG);
        h.push_binary(&unit_header(2, 7, true), ANNEX_B);
        let first = h.next().await;
        let second = h.next().await;
        assert_eq!(
            first,
            FromAdapter::Event(Event::StreamEncoded {
                stream,
                message: EncodedMessage {
                    header: EncodedHeader::Frame(EncodedUnit {
                        stream: 1,
                        codec: EncodedCodec::H264,
                        composite: 7,
                        timestamp_us: 16_667,
                        key: true,
                        width: 1512,
                        height: 982,
                        profile: "42e01f".into(),
                        source: Rectangle {
                            x: 0,
                            y: 0,
                            width: 3024,
                            height: 1964,
                        },
                        device_pixel_ratio: f64_of(2.0),
                    }),
                    payload: Bytes::from_static(ANNEX_B),
                },
            })
        );
        assert_eq!(
            second,
            FromAdapter::Event(Event::StreamEncoded {
                stream,
                message: EncodedMessage {
                    header: EncodedHeader::Still(EncodedStill {
                        stream: 1,
                        codec: EncodedCodec::Png,
                        composite: 7,
                        x: 10,
                        y: 20,
                        width: 300,
                        height: 40,
                        device_pixel_ratio: f64_of(2.0),
                    }),
                    payload: Bytes::from_static(PNG),
                },
            })
        );

        let (dup, _) = h
            .call(ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            })
            .await;
        assert_eq!(
            dup,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::InvalidTarget,
                detail: "an encoded stream already runs on this tab".into(),
            }))
        );

        let (low_ctl, _) = h
            .call(ops::StreamControl {
                tab_id: tab(),
                bitrate: Some(99_999),
                max_fps: None,
                width: None,
                height: None,
                crop: CropChange::Keep,
                keyframe: false,
            })
            .await;
        assert_eq!(
            low_ctl,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::UnsupportedOperation,
                detail: "the encoder takes at least 100000 bit/s".into(),
            }))
        );

        for call in [
            ops::StreamControl {
                tab_id: tab(),
                bitrate: Some(500_000),
                max_fps: None,
                width: None,
                height: None,
                crop: CropChange::Keep,
                keyframe: true,
            },
            ops::StreamControl {
                tab_id: tab(),
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
                crop: CropChange::Set(CropSet {
                    crop: Crop {
                        x: 4,
                        y: 8,
                        width: 640,
                        height: 360,
                    },
                }),
                keyframe: false,
            },
            ops::StreamControl {
                tab_id: tab(),
                bitrate: None,
                max_fps: Some(30),
                width: None,
                height: None,
                crop: CropChange::Clear,
                keyframe: false,
            },
            ops::StreamControl {
                tab_id: tab(),
                bitrate: None,
                max_fps: None,
                width: Some(756),
                height: Some(491),
                crop: CropChange::Keep,
                keyframe: false,
            },
        ] {
            let (applied, _) = h.call(call).await;
            assert_eq!(
                applied.unwrap(),
                StreamApplied {
                    bitrate: None,
                    max_fps: None,
                    width: None,
                    height: None,
                    crop: None,
                }
            );
        }

        h.close_stream(stream).await;
        h.push_binary(&unit_header(1, 8, true), ANNEX_B);
        h.settle().await;
        assert!(h.drain_now().is_empty());

        assert_eq!(
            h.sent("stream_start")[0],
            json!({
                "stream": 1,
                "tab": "7",
                "source": "compositor",
                "encoded": {
                    "codec": "h264",
                    "stills": true,
                    "profile": "constrained-baseline",
                    "bitrate": 2_000_000,
                },
            })
        );
        assert_eq!(
            h.sent("stream_control"),
            vec![
                json!({"stream": 1, "bitrate": 500_000, "keyframe": true}),
                json!({"stream": 1, "crop": {"x": 4, "y": 8, "width": 640, "height": 360}}),
                json!({"stream": 1, "max_fps": 30, "crop": null}),
                json!({"stream": 1, "width": 756, "height": 491}),
            ]
        );
        assert!(h.adapter.handoff.borrow().active.is_empty());

        let lossless = h.send(
            ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::Png,
                stills: true,
                profile: EncodedProfile::ConstrainedHigh,
                bitrate: None,
                max_fps: None,
                width: Some(756),
                height: Some(491),
            },
            30_000,
        );
        let (outcome, _) = h.finish(&lossless).await;
        outcome.unwrap();
        assert_eq!(
            h.sent("stream_start")[1]["encoded"],
            json!({
                "codec": "png",
                "stills": true,
                "profile": "constrained-high",
                "width": 756,
                "height": 491,
            })
        );
        h.close_stream(StreamId::from(lossless.id())).await;

        let (low_open, _) = h
            .call(ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: Some(99_999),
                max_fps: None,
                width: None,
                height: None,
            })
            .await;
        assert_eq!(
            low_open,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::UnsupportedOperation,
                detail: "the encoder takes at least 100000 bit/s".into(),
            }))
        );

        let frames = h.open_frames().await;
        let (no_encoded, _) = h
            .call(ops::StreamControl {
                tab_id: tab(),
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
                crop: CropChange::Keep,
                keyframe: true,
            })
            .await;
        assert_eq!(
            no_encoded,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::InvalidTarget,
                detail: "no encoded stream runs on this tab".into(),
            }))
        );
        h.close_stream(frames).await;
    });
}

#[test]
fn encoded_stream_requires_compositor_and_fails_cleanly_on_start_error() {
    local(async {
        let mut snap = Harness::new(|_, _| None).await;
        let (outcome, _) = snap
            .call(ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            })
            .await;
        assert_eq!(outcome, Err(AdapterError::UnsupportedCodec));
        assert!(snap.methods().is_empty());

        let mut fail = Harness::compositor(|method, _| {
            (method == "stream_start").then_some(Reply::Fail("unexpected"))
        })
        .await;
        let (outcome, _) = fail
            .call(ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            })
            .await;
        assert!(outcome.is_err());
        assert!(fail.adapter.handoff.borrow().active.is_empty());
    });
}

#[test]
fn h264_backpressure_drops_delta_units_and_requests_a_keyframe() {
    local(async {
        let keyframe_asked = Latch::new();
        let asked_for_answer = Rc::clone(&keyframe_asked);
        let mut h = Harness::compositor(move |method, params| {
            if method == "stream_control" && params["keyframe"] == true {
                asked_for_answer.set();
                Some(Reply::Done(json!({})))
            } else {
                None
            }
        })
        .await;
        let ticket = h.send(
            ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: false,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            },
            30_000,
        );
        let (outcome, _) = h.finish(&ticket).await;
        outcome.unwrap();
        let stream = StreamId::from(ticket.id());

        h.written.pause();
        h.push_binary(&unit_header(1, 1, true), ANNEX_B);
        while !h.written.gate.0.lock().unwrap().1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        for composite in 2..=(STREAM_LANE_MESSAGES as u64 + 6) {
            h.push_binary(&unit_header(1, composite, false), ANNEX_B);
        }
        keyframe_asked.wait().await;
        assert!(
            h.sent("stream_control")
                .contains(&json!({"stream": 1, "keyframe": true}))
        );

        let recovery = STREAM_LANE_MESSAGES as u64 + 10;
        h.push_binary(&unit_header(1, recovery, true), ANNEX_B);
        while h.adapter.stream_queued(stream) != 1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.written.resume();
        while h.adapter.stream_queued(stream) > 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }

        let close_events = h.close_stream(stream).await;
        let mut composites = Vec::new();
        for event in close_events {
            if let Event::StreamEncoded {
                message:
                    EncodedMessage {
                        header: EncodedHeader::Frame(unit),
                        ..
                    },
                ..
            } = event
            {
                composites.push((unit.composite, unit.key));
            }
        }
        assert!(composites.contains(&(recovery as i64, true)));
        assert!(composites.len() <= STREAM_LANE_MESSAGES + 1);
    });
}

#[test]
fn stream_opened_during_stop_teardown_is_refused_and_active_stream_ends_before_stop_result() {
    local(async {
        let stop_called = Latch::new();
        let release_stop = Latch::new();
        let called_for_answer = Rc::clone(&stop_called);
        let release_for_answer = Rc::clone(&release_stop);
        let mut h = Harness::new(move |method, _| {
            if method == "stream_stop" {
                called_for_answer.set();
                Some(Reply::Wait(
                    Rc::clone(&release_for_answer),
                    Box::new(Reply::Done(json!({}))),
                ))
            } else {
                None
            }
        })
        .await;

        let stream_a = h.open_frames().await;
        let stop_ticket = h.send(ops::Stop {}, 30_000);
        stop_called.wait().await;

        let open_b_ticket = h.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
        let (open_b_outcome, open_b_events) = h.finish(&open_b_ticket).await;
        assert!(open_b_outcome.is_err());

        release_stop.set();
        let (stop_outcome, stop_events) = h.finish(&stop_ticket).await;
        stop_outcome.unwrap();

        let all_events: Vec<Event> = open_b_events.into_iter().chain(stop_events).collect();
        assert!(all_events.contains(&Event::StreamEnded {
            stream: stream_a,
            reason: StreamEndReason::EngineStopped,
        }));
        assert!(h.methods().iter().any(|method| method == "stream_stop"));
        assert!(h.methods().iter().any(|method| method == "input_release"));
        assert_eq!(h.sent("stream_start").len(), 1);
        h.settle().await;
        assert!(h.drain_now().is_empty());
    });
}

#[test]
fn still_on_full_h264_lane_never_displaces_h264_keyframe_and_replaces_only_stills() {
    local(async {
        let mut h = Harness::compositor(|_, _| None).await;
        let ticket = h.send(
            ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            },
            30_000,
        );
        let (outcome, _) = h.finish(&ticket).await;
        outcome.unwrap();
        let stream = StreamId::from(ticket.id());

        h.written.pause();
        h.push_binary(&unit_header(1, 1, true), ANNEX_B);
        while !h.written.gate.0.lock().unwrap().1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.push_binary(&unit_header(1, 2, true), ANNEX_B);
        for composite in 3..=(STREAM_LANE_MESSAGES as u64 + 1) {
            h.push_binary(&unit_header(1, composite, false), ANNEX_B);
        }
        while h.adapter.stream_queued(stream) != STREAM_LANE_MESSAGES {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.push_binary(&still_header(1, 99), PNG);
        h.settle().await;
        h.written.resume();

        let mut frames_part1 = Vec::new();
        let mut stills_part1 = Vec::new();
        while frames_part1.len() < STREAM_LANE_MESSAGES + 1 {
            if let FromAdapter::Event(Event::StreamEncoded { message, .. }) = h.next().await {
                match message.header {
                    EncodedHeader::Frame(unit) => frames_part1.push((unit.composite, unit.key)),
                    EncodedHeader::Still(still) => stills_part1.push(still.composite),
                }
            }
        }
        assert!(frames_part1.contains(&(2, true)));
        assert!(stills_part1.is_empty());

        h.written.pause();
        h.push_binary(&unit_header(1, 10, true), ANNEX_B);
        while !h.written.gate.0.lock().unwrap().1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.push_binary(&unit_header(1, 11, true), ANNEX_B);
        for composite in 12..=(11 + STREAM_LANE_MESSAGES as u64 - 2) {
            h.push_binary(&unit_header(1, composite, false), ANNEX_B);
        }
        h.push_binary(&still_header(1, 200), PNG);
        while h.adapter.stream_queued(stream) != STREAM_LANE_MESSAGES {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.push_binary(&still_header(1, 201), PNG);
        h.settle().await;
        h.written.resume();

        let mut frames_part2 = Vec::new();
        let mut stills_part2 = Vec::new();
        while frames_part2.len() + stills_part2.len() < STREAM_LANE_MESSAGES + 1 {
            if let FromAdapter::Event(Event::StreamEncoded { message, .. }) = h.next().await {
                match message.header {
                    EncodedHeader::Frame(unit) => frames_part2.push((unit.composite, unit.key)),
                    EncodedHeader::Still(still) => stills_part2.push(still.composite),
                }
            }
        }
        assert!(frames_part2.contains(&(11, true)));
        assert_eq!(stills_part2, vec![201]);

        h.close_stream(stream).await;
    });
}

#[test]
fn h264_opening_buffer_overflow_requests_keyframe_on_activation() {
    local(async {
        let started = Latch::new();
        let release = Latch::new();
        let keyframe_asked = Latch::new();
        let started_for_answer = Rc::clone(&started);
        let release_for_answer = Rc::clone(&release);
        let asked_for_answer = Rc::clone(&keyframe_asked);
        let mut h = Harness::compositor(move |method, params| match method {
            "stream_start" => {
                started_for_answer.set();
                Some(Reply::Wait(
                    Rc::clone(&release_for_answer),
                    Box::new(Reply::Done(json!({"source": "compositor"}))),
                ))
            }
            "stream_control" if params["keyframe"] == true => {
                asked_for_answer.set();
                Some(Reply::Done(json!({})))
            }
            _ => None,
        })
        .await;

        let ticket = h.send(
            ops::StreamEncodedOpen {
                tab_id: tab(),
                codec: EncodedCodec::H264,
                stills: false,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: None,
                max_fps: None,
                width: None,
                height: None,
            },
            30_000,
        );
        started.wait().await;
        h.push_binary(&unit_header(1, 1, true), ANNEX_B);
        for composite in 2..=(STREAM_LANE_MESSAGES as u64 + 4) {
            h.push_binary(&unit_header(1, composite, false), ANNEX_B);
        }
        h.settle().await;
        release.set();

        let (outcome, early_events) = h.finish(&ticket).await;
        outcome.unwrap();
        assert!(early_events.is_empty());
        keyframe_asked.wait().await;
        let stream = StreamId::from(ticket.id());

        h.push_binary(&unit_header(1, 50, false), ANNEX_B);
        h.push_binary(&unit_header(1, 51, true), ANNEX_B);
        let mut received = Vec::new();
        while received.last() != Some(&(51, true)) {
            if let FromAdapter::Event(Event::StreamEncoded {
                message:
                    EncodedMessage {
                        header: EncodedHeader::Frame(unit),
                        ..
                    },
                ..
            }) = h.next().await
            {
                received.push((unit.composite, unit.key));
            }
        }
        assert_eq!(received.first(), Some(&(1, true)));
        assert!(!received.iter().any(|(composite, _)| *composite == 50));
        assert_eq!(received.last(), Some(&(51, true)));
        h.close_stream(stream).await;
    });
}

#[test]
fn channel_loss_during_stream_open_returns_channel_lost() {
    local(async {
        let started = Latch::new();
        let never = Latch::new();
        let started_for_answer = Rc::clone(&started);
        let never_for_answer = Rc::clone(&never);
        let mut h = Harness::new(move |method, _| {
            if method == "stream_start" {
                started_for_answer.set();
                Some(Reply::Wait(
                    Rc::clone(&never_for_answer),
                    Box::new(Reply::Done(json!({}))),
                ))
            } else {
                None
            }
        })
        .await;

        let ticket = h.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
        started.wait().await;
        h.drop_channel();
        let (outcome, events) = h.finish(&ticket).await;
        assert!(events.is_empty());
        assert_eq!(
            outcome,
            Err(AdapterError::DriverFailure(DriverFailure {
                stage: DiagnosticStage::Transport,
                cause: SanitizedCause::EngineTransportFailure,
                code: ErrorCode::BrowserCrashed,
                detail: "the browser channel closed".into(),
            }))
        );
    });
}

#[test]
fn malformed_binary_header_closes_the_channel_and_ends_active_streams() {
    local(async {
        for bad_header in [&b"[1, 2]"[..], &b"not-json"[..], &b"\xff\xfe"[..]] {
            let mut h = Harness::new(|_, _| None).await;
            let stream = h.open_frames().await;
            let bytes = encode_binary(bad_header, JPEG).unwrap();
            let _ = h.peer.send(bytes);
            assert_eq!(
                h.next().await,
                FromAdapter::Event(Event::StreamEnded {
                    stream,
                    reason: StreamEndReason::EngineStopped,
                })
            );
            assert!(h.adapter.channel().is_err());
        }
    });
}

#[test]
fn paused_stdout_stream_close_purges_queued_frames_and_writes_nothing_after_close_result() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let stream = h.open_frames().await;

        h.written.pause();
        h.push_binary(&jpeg_header(1, 10, 20), JPEG);
        while !h.written.gate.0.lock().unwrap().1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.push_binary(&jpeg_header(1, 30, 40), JPEG);
        while h.adapter.stream_queued(stream) != 1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }

        let close_ticket = h.send(ops::StreamClose { stream }, 30_000);
        while !h.methods().iter().any(|method| method == "input_release") {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        h.written.resume();

        let (outcome, events_before_close) = h.finish(&close_ticket).await;
        outcome.unwrap();
        assert_eq!(events_before_close.len(), 1);
        assert!(matches!(
            &events_before_close[0],
            Event::StreamFrame { frame, .. } if frame.width == 10 && frame.height == 20
        ));

        h.push_binary(&jpeg_header(1, 50, 60), JPEG);
        h.settle().await;
        assert!(h.drain_now().is_empty());
    });
}

#[test]
fn negative_tap_clicks_do_not_glide_and_huge_keystroke_count_does_not_overflow() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        h.forward(ForwardedInput::PointerMove(PointerMove {
            point: pt(300.0, 200.0),
        }))
        .await
        .unwrap();
        h.forward(ForwardedInput::PointerTap(PointerTap {
            point: pt(300.0, 200.0),
            button: PointerButton::Left,
            clicks: -1,
        }))
        .await
        .unwrap();
        let tap_steps = h.runs()[1]["steps"].as_array().unwrap().clone();
        assert_eq!(tap_steps.len(), 2);
        assert_eq!(tap_steps[0]["kind"], "down");
        assert_eq!(tap_steps[0]["at"], 0.0);

        let ticket = h.send(
            ops::ForwardInput {
                tab_id: tab(),
                event: ForwardedInput::KeyStroke(KeyStroke {
                    key: "Backspace".into(),
                    count: i64::MAX,
                }),
            },
            150,
        );
        let (outcome, _) = h.finish(&ticket).await;
        assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
    });
}

struct PrivatePeer {
    log: Log,
    peer: mpsc::UnboundedSender<Vec<u8>>,
}

impl PrivatePeer {
    fn attach(
        adapter: &Rc<Adapter>,
        source: FrameSource,
        answer: impl Fn(&str, &Value) -> Option<Reply> + 'static,
    ) -> Self {
        let (ours, peer_stream) = UnixStream::pair().unwrap();
        let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
        {
            let mut private = adapter.private.borrow_mut();
            private.set_channel(Some(Rc::clone(&channel)));
            private.set_stream_source(source);
        }
        let reader_channel = Rc::clone(&channel);
        let reader_adapter = Rc::clone(adapter);
        tokio::task::spawn_local(async move {
            reader
                .run(
                    &reader_channel,
                    |event| {
                        if reader_adapter
                            .is_active_channel_for(BrowserKind::Private, &reader_channel)
                        {
                            reader_adapter.extension_event(BrowserKind::Private, event);
                        }
                    },
                    |header, payload| {
                        if reader_adapter
                            .is_active_channel_for(BrowserKind::Private, &reader_channel)
                        {
                            reader_adapter.extension_binary(
                                BrowserKind::Private,
                                &reader_channel,
                                header,
                                payload,
                            );
                        }
                    },
                )
                .await;
            reader_adapter.channel_closed(BrowserKind::Private, &reader_channel);
        });
        let log = Log::default();
        let (peer, outgoing) = mpsc::unbounded_channel();
        tokio::task::spawn_local(serve(
            peer_stream,
            Rc::new(answer),
            Rc::clone(&log),
            peer.clone(),
            outgoing,
        ));
        Self { log, peer }
    }

    fn push_binary(&self, header: &Value, payload: &[u8]) {
        let bytes = encode_binary(&serde_json::to_vec(header).unwrap(), payload).unwrap();
        let _ = self.peer.send(bytes);
    }

    fn drop_channel(&self) {
        let _ = self.peer.send(Vec::new());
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
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params.clone())
            .collect()
    }
}

#[test]
fn private_tab_streams_handoff_input_focused_field_and_window_ops_route_to_private_browser() {
    local(async {
        let mut h = Harness::compositor(|_, _| None).await;
        let private =
            PrivatePeer::attach(
                &h.adapter,
                FrameSource::Compositor,
                |method, params| match (method, params["name"].as_str()) {
                    ("field_focused", _) => Some(Reply::Done(json!({
                        "rect": [10, 20, 120, 28],
                        "password": true,
                        "login": "current-password",
                        "paired": true,
                    }))),
                    ("window_room", _) => Some(Reply::Done(json!({
                        "normal": {"width": 1200, "height": 800},
                        "chrome": {"width": 0, "height": 80},
                        "available_height": 900,
                    }))),
                    ("window_size", _) => Some(Reply::Done(json!({"width": 640, "height": 480}))),
                    ("input_read", Some("viewport")) => {
                        Some(Reply::Done(json!({"value": viewport(640, 480)})))
                    }
                    ("stream_control", _) => Some(Reply::Done(json!({"bitrate": 500_000}))),
                    _ => None,
                },
            );
        let ptab = TabId::new("private-1");
        h.adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Private, ptab.clone(), "p1".to_owned());

        let open_ticket = h.send(
            ops::StreamFramesOpen {
                tab_id: ptab.clone(),
            },
            30_000,
        );
        let (outcome, _) = h.finish(&open_ticket).await;
        outcome.unwrap();
        let private_stream = StreamId::from(open_ticket.id());
        let started = private.sent("stream_start");
        assert_eq!(started.len(), 1);
        assert_eq!(started[0]["tab"], "p1");
        assert_eq!(started[0]["source"], "compositor");
        assert!(h.methods().is_empty());

        let ext_id = started[0]["stream"].as_u64().unwrap();
        h.push_binary(&jpeg_header(ext_id, 99, 99), JPEG);
        h.settle().await;
        assert!(h.drain_now().is_empty());

        private.push_binary(&jpeg_header(ext_id, 640, 480), JPEG);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream: private_stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 640,
                    height: 480,
                },
            })
        );

        let (outcome, _) = h
            .call(ops::ForwardInput {
                tab_id: ptab.clone(),
                event: ForwardedInput::PointerMove(PointerMove {
                    point: pt(120.0, 80.0),
                }),
            })
            .await;
        outcome.unwrap();
        let (field_outcome, _) = h
            .call(ops::FocusedField {
                tab_id: ptab.clone(),
            })
            .await;
        let field = field_outcome.unwrap();
        assert!(field.editable);
        assert!(field.password);
        assert_eq!(field.login, LoginRole::CurrentPassword);

        let (room_outcome, _) = h
            .call(ops::WindowRoom {
                tab_id: ptab.clone(),
            })
            .await;
        assert_eq!(
            room_outcome.unwrap(),
            Some(WindowRoom {
                normal: WindowSize {
                    width: 1200,
                    height: 800,
                },
                chrome: WindowSize {
                    width: 0,
                    height: 80,
                },
                available_height: 900,
            })
        );

        let (size_outcome, _) = h
            .call(ops::SizeWindow {
                tab_id: ptab.clone(),
                size: Some(WindowSize {
                    width: 640,
                    height: 480,
                }),
            })
            .await;
        size_outcome.unwrap();

        let encoded_ticket = h.send(
            ops::StreamEncodedOpen {
                tab_id: ptab.clone(),
                codec: EncodedCodec::H264,
                stills: true,
                profile: EncodedProfile::ConstrainedBaseline,
                bitrate: Some(400_000),
                max_fps: Some(30),
                width: None,
                height: None,
            },
            30_000,
        );
        let (outcome, _) = h.finish(&encoded_ticket).await;
        outcome.unwrap();
        let encoded_stream = StreamId::from(encoded_ticket.id());
        let encoded_ext = private.sent("stream_start")[1]["stream"].as_u64().unwrap();

        let (ctrl_outcome, _) = h
            .call(ops::StreamControl {
                tab_id: ptab.clone(),
                bitrate: Some(500_000),
                max_fps: None,
                width: None,
                height: None,
                crop: CropChange::Keep,
                keyframe: true,
            })
            .await;
        assert_eq!(ctrl_outcome.unwrap().bitrate, Some(500_000));

        h.push_binary(&unit_header(encoded_ext, 1, true), ANNEX_B);
        h.settle().await;
        assert!(h.drain_now().is_empty());

        private.push_binary(&unit_header(encoded_ext, 2, true), ANNEX_B);
        assert!(matches!(
            h.next().await,
            FromAdapter::Event(Event::StreamEncoded {
                stream,
                message: EncodedMessage {
                    header: EncodedHeader::Frame(EncodedUnit { composite: 2, .. }),
                    ..
                },
            }) if stream == encoded_stream
        ));

        let (close_frames, _) = h
            .call(ops::StreamClose {
                stream: private_stream,
            })
            .await;
        close_frames.unwrap();
        let (close_encoded, _) = h
            .call(ops::StreamClose {
                stream: encoded_stream,
            })
            .await;
        close_encoded.unwrap();

        assert!(
            h.methods().is_empty(),
            "main browser received {:?}",
            h.methods()
        );
        assert!(private.methods().iter().any(|m| m == "input_run"));
        assert!(private.methods().iter().any(|m| m == "field_focused"));
        assert!(private.methods().iter().any(|m| m == "window_room"));
        assert!(private.methods().iter().any(|m| m == "window_size"));
        assert!(private.methods().iter().any(|m| m == "stream_control"));
        assert_eq!(private.sent("stream_stop").len(), 2);
        assert_eq!(private.sent("input_release").len(), 2);
    });
}

#[test]
fn retiring_or_stopping_private_browser_closes_private_streams_without_disrupting_main_stream() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let main_stream = h.open_frames().await;
        let main_ext = h.sent("stream_start")[0]["stream"].as_u64().unwrap();

        let private_one = PrivatePeer::attach(&h.adapter, FrameSource::Snapshot, |_, _| None);
        let ptab_one = TabId::new("private-1");
        h.adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Private, ptab_one.clone(), "p1".to_owned());
        let p_ticket_one = h.send(
            ops::StreamFramesOpen {
                tab_id: ptab_one.clone(),
            },
            30_000,
        );
        h.finish(&p_ticket_one).await.0.unwrap();
        let private_stream_one = StreamId::from(p_ticket_one.id());

        h.adapter
            .retire_private(crate::private::PrivateCaller::Watchdog)
            .await;
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: private_stream_one,
                reason: StreamEndReason::TabClosed,
            })
        );
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::PageClosed { tab_id: ptab_one })
        );

        h.push_binary(&jpeg_header(main_ext, 100, 50), JPEG);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream: main_stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 100,
                    height: 50,
                },
            })
        );
        drop(private_one);

        let private_two = PrivatePeer::attach(&h.adapter, FrameSource::Snapshot, |_, _| None);
        let ptab_two = TabId::new("private-2");
        h.adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Private, ptab_two.clone(), "p2".to_owned());
        let p_ticket_two = h.send(ops::StreamFramesOpen { tab_id: ptab_two }, 30_000);
        h.finish(&p_ticket_two).await.0.unwrap();
        let private_stream_two = StreamId::from(p_ticket_two.id());

        h.adapter.stop_private().await.unwrap();
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: private_stream_two,
                reason: StreamEndReason::EngineStopped,
            })
        );
        assert_eq!(private_two.sent("stream_stop").len(), 1);
        assert_eq!(private_two.sent("input_release").len(), 1);
        assert!(h.sent("stream_stop").is_empty());

        h.push_binary(&jpeg_header(main_ext, 200, 120), JPEG);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream: main_stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 200,
                    height: 120,
                },
            })
        );

        let private_three = PrivatePeer::attach(&h.adapter, FrameSource::Snapshot, |_, _| None);
        let ptab_three = TabId::new("private-3");
        h.adapter
            .tabs
            .borrow_mut()
            .bind(BrowserKind::Private, ptab_three.clone(), "p3".to_owned());
        let p_ticket_three = h.send(ops::StreamFramesOpen { tab_id: ptab_three }, 30_000);
        h.finish(&p_ticket_three).await.0.unwrap();
        let private_stream_three = StreamId::from(p_ticket_three.id());

        h.adapter.reset_browser_tabs(BrowserKind::Private);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: private_stream_three,
                reason: StreamEndReason::EngineStopped,
            })
        );
        drop(private_three);

        h.push_binary(&jpeg_header(main_ext, 320, 240), JPEG);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream: main_stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 320,
                    height: 240,
                },
            })
        );
    });
}

#[test]
fn forgetting_a_private_tab_or_dropping_private_channel_ends_only_private_streams() {
    local(async {
        let mut h = Harness::new(|_, _| None).await;
        let main_stream = h.open_frames().await;
        let main_ext = h.sent("stream_start")[0]["stream"].as_u64().unwrap();

        let private = PrivatePeer::attach(&h.adapter, FrameSource::Snapshot, |_, _| None);
        let ptab_one = TabId::new("private-1");
        let ptab_two = TabId::new("private-2");
        {
            let mut tabs = h.adapter.tabs.borrow_mut();
            tabs.bind(BrowserKind::Private, ptab_one.clone(), "p1".to_owned());
            tabs.bind(BrowserKind::Private, ptab_two.clone(), "p2".to_owned());
        }
        let p_ticket_one = h.send(
            ops::StreamFramesOpen {
                tab_id: ptab_one.clone(),
            },
            30_000,
        );
        h.finish(&p_ticket_one).await.0.unwrap();
        let private_stream_one = StreamId::from(p_ticket_one.id());

        let p_ticket_two = h.send(ops::StreamFramesOpen { tab_id: ptab_two }, 30_000);
        h.finish(&p_ticket_two).await.0.unwrap();
        let private_stream_two = StreamId::from(p_ticket_two.id());

        h.adapter
            .forget_bound_tab(BrowserKind::Private, &ptab_one, "p1");
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: private_stream_one,
                reason: StreamEndReason::TabClosed,
            })
        );
        h.settle().await;
        assert_eq!(private.sent("stream_stop").len(), 1);

        private.drop_channel();
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamEnded {
                stream: private_stream_two,
                reason: StreamEndReason::EngineStopped,
            })
        );

        h.push_binary(&jpeg_header(main_ext, 150, 90), JPEG);
        assert_eq!(
            h.next().await,
            FromAdapter::Event(Event::StreamFrame {
                stream: main_stream,
                frame: Frame {
                    jpeg: Bytes::from_static(JPEG),
                    width: 150,
                    height: 90,
                },
            })
        );
    });
}
