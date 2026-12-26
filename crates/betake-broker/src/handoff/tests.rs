use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{EncodedCodec, EncodedProfile, Frame};
use betake_core::browser::IDLE_STOP;
use betake_core::handoff::adapter::{
    FocusedField, ForwardedInput, HistoryDirection, LoginRole, WindowRoom, WindowSize,
};
use betake_core::handoff::message::MAX_PASTE_CHARS;
use betake_core::handoff::window::ViewerArea;
use betake_core::handoff_machine::{ViewAccess, ViewEntry, ViewFallback};
use betake_core::navigation::Direction;
use betake_core::{
    Command, ErrorCode, Inspection, SessionId, SessionValue, Span, SupervisionPolicy, TabId,
};
use betake_observation::LookupKind;
use betake_protocol::{
    ClockCommand, ClockStep, Integer, JsonString, Object, Outcome, RequestId, Value as Wire,
};
use betake_registry::Operation;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::sync::{Notify, mpsc};
use tokio::task::LocalSet;

use crate::adapter_client::EngineError;
use crate::broker::{Admitted, Broker, BrowserSetup, HandoffViewSetup, Submitted};
use crate::clock::Clock;
use crate::engine::{Launcher, StreamItem};
use crate::handoff::driver::{
    BoxFuture, HandoffDriver, StreamHandle, VIEWER_GRACE_SPAN, WindowFit,
};
use crate::handoff::loopback::{LoopbackView, MESSAGE_BYTES};
use crate::handoff::{ActiveHandoff, HandoffView, ViewError, handoff_site};
use crate::identity::random_uuid;
use crate::recorder::Recorder;
use crate::requests::Recorded;
use crate::security::Security;
use crate::tailnet_view::NODE_NOT_SET_UP;
use crate::usage::ClientUsage;

const SIGN_IN_URL: &str = "https://accounts.example.com/login";
const VIEWER_A: &str = "0123456789abcdef0123456789abcdef";
const VIEWER_B: &str = "fedcba9876543210fedcba9876543210";

struct Scripted {
    directory: PathBuf,
}

impl Scripted {
    fn new(name: &str, replies: &Value) -> Self {
        Self::able(name, &["core"], replies)
    }

    fn able(name: &str, capabilities: &[&str], replies: &Value) -> Self {
        let directory =
            std::env::temp_dir().join(format!("betake-handoff-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        let script = json!({"replies": replies, "welcome": {"capabilities": capabilities}});
        std::fs::write(directory.join("script-1.json"), script.to_string()).expect("script");
        Self { directory }
    }

    fn launcher(&self) -> Launcher {
        Launcher {
            command: crate::fake_adapter::launches(&self.directory),
            config: None,
        }
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn created(tab: &str, url: &str, title: &str) -> Value {
    json!({"operation": "create_tab", "result": {"tab_id": tab, "url": url, "title": title}})
}

fn session(name: &str) -> SessionId {
    SessionId::for_session(Some(&SessionValue::new(name).expect("session")))
}

fn run_local<Done: std::future::Future<Output = ()>>(future: Done) {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("runtime");
    LocalSet::new().block_on(&runtime, future);
}

fn scenario<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    handoff_view: HandoffViewSetup,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    let journal = script.directory.join("journal");
    let clock = Clock::controllable();
    let recorder =
        Recorder::open(&journal, random_uuid().expect("uuid"), clock.wall()).expect("journal");
    let now = betake_artifacts::Wall::from_micros(clock.wall().as_micros());
    let setup = BrowserSetup {
        stores: crate::broker::ArtifactStores {
            captures: None,
            looks: betake_artifacts::ArtifactStore::open(script.directory.join("looks"), now).ok(),
            downloads: betake_artifacts::ArtifactStore::open(
                script.directory.join("downloads"),
                now,
            )
            .ok(),
            protected: Vec::new(),
        },
        launcher: Some(script.launcher()),
        security: Security::new(&script.directory, None),
        policy: SupervisionPolicy::default(),
        start_browser: false,
        classifier: Rc::new(betake_classifier::PageClassifier::load().expect("classifier")),
        account_sites: Vec::new(),
        handoff_view,
        machine_setup: None,
        search_engines: Vec::new(),
        harness_control: false,
        lab: crate::lab::LabSettings::signed_in_only(),
        vault: crate::credentials::VaultSettings::absent(),
    };
    let broker = Rc::new(Broker::new(clock, recorder, Vec::new(), setup));
    run_local(async {
        broker.start_housekeeping();
        test(Rc::clone(&broker)).await;
        broker.stop().await;
    });
}

async fn settle(broker: &Broker) {
    let clock = broker.clock.controls().expect("a controllable clock");
    clock
        .answer(ClockCommand::Read {
            until_wait_us: None,
        })
        .await;
}

async fn advance(broker: &Broker, us: u64) {
    let clock = broker.clock.controls().expect("a controllable clock");
    clock
        .answer(ClockCommand::Advance {
            us: ClockStep::new(us).expect("a step"),
        })
        .await;
}

async fn ask(
    broker: &Rc<Broker>,
    session: SessionId,
    name: &str,
    command: Command,
) -> Rc<Recorded> {
    let operation = match &command {
        Command::PageGetUrl { .. } => Operation::PageGetUrl,
        Command::PageGetTitle { .. } => Operation::PageGetTitle,
        Command::PageSnapshot { .. } => Operation::PageSnapshot,
        Command::PageRead { .. } => Operation::PageRead,
        Command::PageData { .. } => Operation::PageData,
        Command::PageSave { .. } => Operation::PageSave,
        Command::WebSearch { .. } => Operation::WebSearch,
        Command::WebFetch { .. } => Operation::WebFetch,
        Command::PageOpen { .. } => Operation::PageOpen,
        Command::PageReload { .. } => Operation::PageReload,
        Command::PageTraverse {
            direction: Direction::Back,
            ..
        } => Operation::PageBack,
        Command::PageTraverse {
            direction: Direction::Forward,
            ..
        } => Operation::PageForward,
        Command::PageFind { lookup, .. } => match lookup.kind {
            LookupKind::Role => Operation::PageFindRole,
            LookupKind::Label => Operation::PageFindLabel,
            LookupKind::Text => Operation::PageFindText,
        },
        Command::PageInspect { inspection, .. } => match inspection {
            Inspection::Text => Operation::PageGetText,
            Inspection::Value => Operation::PageGetValue,
            Inspection::Attribute { .. } => Operation::PageGetAttribute,
        },
        Command::PageWaitUrl { .. } => Operation::PageWaitUrl,
        Command::PageWaitText { .. } => Operation::PageWaitText,
        Command::PageWaitIdle { .. } => Operation::PageWaitIdle,
        Command::PageWaitRef { .. } => Operation::PageWaitRef,
        Command::TabList => Operation::TabList,
        Command::TabNew { .. } => Operation::TabNew,
        Command::TabSelect { .. } => Operation::TabSelect,
        Command::TabClose { .. } => Operation::TabClose,
        Command::TabHandoff { .. } => Operation::TabHandoff,
        Command::TabTakeBack { .. } => Operation::TabTakeBack,
        Command::ViewStatus => Operation::ViewStatus,
        Command::LogsList(_) => Operation::LogsList,
        Command::LogsExport(_) => Operation::LogsExport,
        Command::PageInput { input, .. } => input.operation(),
        Command::PageNamedInput { named, .. } => named.operation(),
        Command::PageFillSecret { .. } => Operation::PageFillSecret,
        Command::PageCaptureSecret { .. } => Operation::PageCaptureSecret,
        Command::PageCaptureReveal { .. } => Operation::PageCaptureReveal,
        Command::PageCaptureEnd { .. } => Operation::PageCaptureEnd,
        Command::DialogAnswer { answer, .. } => answer.operation(),
        Command::PageImage { imaging, .. } => imaging.operation(),
        Command::PageWaitDownload => Operation::PageWaitDownload,
        Command::RequestStatus { .. }
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::CaptureStart { .. }
        | Command::CaptureStop
        | Command::CaptureStatus
        | Command::CapturePurge
        | Command::ViewSetup
        | Command::SecurityStatus
        | Command::LabOpen { .. }
        | Command::MachineSetup => panic!("unexpected test command"),
    };
    broker.enter(session, None);
    let slot = broker.request_slot().await.expect("slot");
    let id = RequestId::new(&JsonString::from(name)).expect("request id");
    let admitted = Admitted::Ready {
        operation,
        command,
        queue_deadline: betake_core::Deadline::new(broker.clock.monotonic(), 60_000),
        execution_timeout_ms: Some(15_000),
    };
    let Submitted { mut progress, .. } = broker
        .submit(session, &id, admitted, ClientUsage::default(), None, slot)
        .expect("submitted");
    progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .expect("terminal")
        .terminal()
        .cloned()
        .expect("terminal")
}

fn ok_result(recorded: &Rc<Recorded>) -> Object {
    match &recorded.terminal.outcome {
        Outcome::Succeeded(result) => result.clone(),
        Outcome::Failed(error) => panic!(
            "request {:?} failed: {} ({})",
            recorded.terminal.request_id,
            error.code.text().to_utf8().unwrap_or_default(),
            error.detail.text().to_utf8().unwrap_or_default()
        ),
    }
}

fn err_code(recorded: &Rc<Recorded>) -> (String, String) {
    match &recorded.terminal.outcome {
        Outcome::Failed(error) => (
            error.code.text().to_utf8().expect("code"),
            error.detail.text().to_utf8().expect("detail"),
        ),
        Outcome::Succeeded(result) => panic!("expected error, got {result:?}"),
    }
}

fn text_field(object: &Object, key: &str) -> String {
    match object.get(key) {
        Some(Wire::String(value)) => value.to_utf8().expect("utf8"),
        other => panic!("expected string at {key}, got {other:?}"),
    }
}

#[derive(Default)]
struct StubView {
    admitted: RefCell<Vec<Rc<ActiveHandoff>>>,
    revoked: RefCell<Vec<String>>,
}

impl StubView {
    fn last(&self) -> Rc<ActiveHandoff> {
        self.admitted
            .borrow()
            .last()
            .cloned()
            .expect("admitted handoff")
    }
}

impl HandoffView for StubView {
    fn start(&self) {}

    fn refusal(&self) -> Option<&'static str> {
        None
    }

    fn admit(
        &self,
        handoff: Rc<ActiveHandoff>,
    ) -> BoxFuture<'_, Result<Option<String>, ViewError>> {
        Box::pin(async move {
            let link = format!("http://127.0.0.1:9999/h/{}/", handoff.token());
            self.admitted.borrow_mut().push(handoff);
            Ok(Some(link))
        })
    }

    fn entry(&self, handoff: &ActiveHandoff) -> ViewEntry {
        ViewEntry {
            access: ViewAccess::Link(format!("http://127.0.0.1:9999/h/{}/", handoff.token())),
            warning: None,
        }
    }

    fn status(&self) -> Object {
        let mut status = Object::new();
        status.insert("mode", Wire::String(JsonString::from("stub")));
        status.insert("ready", Wire::Bool(true));
        status
    }

    fn revoke(&self, handoff: &ActiveHandoff) -> BoxFuture<'_, ()> {
        let token = handoff.token().to_owned();
        Box::pin(async move {
            self.revoked.borrow_mut().push(token);
        })
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct FakeStream {
    rx: mpsc::UnboundedReceiver<StreamItem>,
    on_close: Option<Box<dyn FnOnce()>>,
}

impl StreamHandle for FakeStream {
    fn recv(&mut self) -> BoxFuture<'_, Option<StreamItem>> {
        Box::pin(async move { self.rx.recv().await })
    }

    fn close(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        if let Some(on_close) = self.on_close.take() {
            on_close();
        }
        Box::pin(async {})
    }
}

#[derive(Debug, Clone, PartialEq)]
enum DriverCall {
    Input(TabId, String),
    History(TabId, HistoryDirection),
    WindowSize(TabId, Option<WindowSize>),
    StreamStart(TabId),
    StreamStop(TabId),
}

struct FakeDriver {
    calls: Rc<RefCell<Vec<DriverCall>>>,
    room: RefCell<Option<WindowRoom>>,
    focused: RefCell<Option<FocusedField>>,
    streamed_frame: RefCell<Frame>,
    hold_forwarding: Cell<bool>,
    forward_gate: Rc<Notify>,
}

impl FakeDriver {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            calls: Rc::new(RefCell::new(Vec::new())),
            room: RefCell::new(None),
            focused: RefCell::new(None),
            streamed_frame: RefCell::new(Frame {
                width: 320,
                height: 200,
                jpeg: Bytes::from_static(b"\xff\xd8FAKEJPEG\xff\xd9"),
            }),
            hold_forwarding: Cell::new(false),
            forward_gate: Rc::new(Notify::new()),
        })
    }
}

impl HandoffDriver for FakeDriver {
    fn open_frame_stream(
        &self,
        tab_id: TabId,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        let calls = Rc::clone(&self.calls);
        let frame = self.streamed_frame.borrow().clone();
        Box::pin(async move {
            calls.borrow_mut().push(DriverCall::StreamStart(tab_id));
            let (tx, rx) = mpsc::unbounded_channel();
            let _ = tx.send(StreamItem::Frame(frame));
            let stop_calls = Rc::clone(&calls);
            Ok(Box::new(FakeStream {
                rx,
                on_close: Some(Box::new(move || {
                    stop_calls.borrow_mut().push(DriverCall::StreamStop(tab_id));
                })),
            }) as Box<dyn StreamHandle>)
        })
    }

    fn open_encoded_stream(
        &self,
        _tab_id: TabId,
        _codec: EncodedCodec,
        _stills: bool,
        _profile: EncodedProfile,
        _bitrate: Option<i64>,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        Box::pin(async {
            Err(EngineError::Adapter(
                betake_adapter_protocol::types::AdapterError::UnsupportedCodec,
            ))
        })
    }

    fn stream_control(
        &self,
        _tab_id: TabId,
        _bitrate: Option<i64>,
        _max_fps: Option<i64>,
        _keyframe: bool,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }

    fn forward_input(
        &self,
        tab_id: TabId,
        input: ForwardedInput,
    ) -> BoxFuture<'_, Result<bool, EngineError>> {
        Box::pin(async move {
            let label = match &input {
                ForwardedInput::PointerMove { point } => format!("move:{}:{}", point.x, point.y),
                ForwardedInput::PointerAim { point } => format!("aim:{}:{}", point.x, point.y),
                ForwardedInput::PointerPress {
                    button, pressed, ..
                } => format!("press:{button:?}:{pressed}"),
                ForwardedInput::PointerTap { point, .. } => format!("tap:{}:{}", point.x, point.y),
                ForwardedInput::PointerPath { points } => format!("path:{}", points.len()),
                ForwardedInput::WheelTurn { delta, .. } => {
                    format!("wheel:{}:{}", delta.x, delta.y)
                }
                ForwardedInput::PanGesture { phase, .. } => format!("pan:{phase:?}"),
                ForwardedInput::KeyPress { key, pressed } => format!("key:{key}:{pressed}"),
                ForwardedInput::KeyStroke { key, .. } => format!("stroke:{key}"),
                ForwardedInput::TextEntry { text } => {
                    format!("text:{}", text.to_utf8().unwrap_or_default())
                }
                ForwardedInput::PastedText { text, .. } => format!("paste:{text}"),
                ForwardedInput::FilledLogin { .. } => "fill".to_owned(),
            };
            self.calls
                .borrow_mut()
                .push(DriverCall::Input(tab_id, label));
            while self.hold_forwarding.get() {
                self.forward_gate.notified().await;
            }
            Ok(true)
        })
    }

    fn focused_field(&self, _tab_id: TabId) -> BoxFuture<'_, Result<FocusedField, EngineError>> {
        Box::pin(async move {
            Ok(self.focused.borrow().unwrap_or(FocusedField {
                editable: false,
                password: false,
                rect: None,
                caret: None,
                login: LoginRole::None,
                paired: false,
            }))
        })
    }

    fn traverse_history(
        &self,
        tab_id: TabId,
        direction: HistoryDirection,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.calls
                .borrow_mut()
                .push(DriverCall::History(tab_id, direction));
            Ok(())
        })
    }

    fn window_room(
        &self,
        _tab_id: TabId,
    ) -> BoxFuture<'_, Result<Option<WindowRoom>, EngineError>> {
        Box::pin(async move { Ok(*self.room.borrow()) })
    }

    fn size_window(
        &self,
        tab_id: TabId,
        size: Option<WindowSize>,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.calls
                .borrow_mut()
                .push(DriverCall::WindowSize(tab_id, size));
            Ok(())
        })
    }
}

fn parse_authority(link: &str) -> (&str, &str) {
    let rest = link.strip_prefix("http://").expect("http link");
    rest.split_once('/').expect("path")
}

async fn raw_http(authority: &str, request: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut stream = TcpStream::connect(authority).await.expect("connect");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("header end");
    let head = String::from_utf8_lossy(response.get(..split).expect("head")).into_owned();
    let body = response.get(split + 4..).expect("body").to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16");
    let headers = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    (status, headers, body)
}

struct WsClient {
    stream: TcpStream,
    buffer: VecDeque<u8>,
}

impl WsClient {
    async fn connect(
        authority: &str,
        path: &str,
        origin: Option<&str>,
    ) -> Result<(Self, String), u16> {
        let key = STANDARD.encode(b"0123456789abcdef");
        Self::connect_with_key(authority, path, origin, &key).await
    }

    async fn connect_with_key(
        authority: &str,
        path: &str,
        origin: Option<&str>,
        key: &str,
    ) -> Result<(Self, String), u16> {
        let mut stream = TcpStream::connect(authority).await.expect("connect");
        let origin_line = origin.map_or_else(
            || format!("Origin: http://{authority}\r\n"),
            |origin| format!("Origin: {origin}\r\n"),
        );
        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {authority}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             {origin_line}\r\n"
        );
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut head = Vec::new();
        let split = loop {
            let mut chunk = [0_u8; 1024];
            let read = stream.read(&mut chunk).await.expect("read");
            assert!(read > 0, "eof before headers");
            head.extend_from_slice(chunk.get(..read).expect("chunk"));
            if let Some(pos) = head.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos;
            }
        };
        let header_text = String::from_utf8_lossy(head.get(..split).expect("head")).into_owned();
        let mut lines = header_text.split("\r\n");
        let status: u16 = lines
            .next()
            .expect("status")
            .split_whitespace()
            .nth(1)
            .expect("code")
            .parse()
            .expect("u16");
        if status != 101 {
            return Err(status);
        }
        let accept = lines
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("sec-websocket-accept")
                    .then(|| value.trim().to_owned())
            })
            .expect("accept header");
        let leftover = head
            .get(split + 4..)
            .expect("leftover")
            .iter()
            .copied()
            .collect();
        Ok((
            Self {
                stream,
                buffer: leftover,
            },
            accept,
        ))
    }

    async fn read_exact(&mut self, len: usize) -> Option<Vec<u8>> {
        while self.buffer.len() < len {
            let mut chunk = [0_u8; 4096];
            let read = self.stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            self.buffer.extend(chunk.get(..read)?.iter().copied());
        }
        Some(self.buffer.drain(..len).collect())
    }

    async fn recv_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let head = self.read_exact(2).await?;
        let opcode = head.first().copied()? & 0x0f;
        let len_code = head.get(1).copied()? & 0x7f;
        let length = match len_code {
            0..=125 => usize::from(len_code),
            126 => {
                let bytes = self.read_exact(2).await?;
                usize::from(u16::from_be_bytes([bytes[0], bytes[1]]))
            }
            _ => {
                let bytes = self.read_exact(8).await?;
                usize::try_from(u64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]))
                .ok()?
            }
        };
        let payload = self.read_exact(length).await?;
        Some((opcode, payload))
    }

    async fn send_masked(&mut self, fin: bool, rsv: u8, opcode: u8, payload: &[u8]) {
        let mask = [0x12_u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push((if fin { 0x80 } else { 0 }) | (rsv << 4) | (opcode & 0x0f));
        if payload.len() < 126 {
            frame.push(0x80 | u8::try_from(payload.len()).expect("len"));
        } else if payload.len() <= usize::from(u16::MAX) {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&u16::try_from(payload.len()).expect("u16").to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&frame).await.expect("write");
    }

    async fn send_unmasked(&mut self, opcode: u8, payload: &[u8]) {
        let mut frame = Vec::with_capacity(payload.len() + 4);
        frame.push(0x80 | (opcode & 0x0f));
        frame.push(u8::try_from(payload.len()).expect("len"));
        frame.extend_from_slice(payload);
        self.stream.write_all(&frame).await.expect("write");
    }

    async fn send_text(&mut self, text: &str) {
        self.send_masked(true, 0, 1, text.as_bytes()).await;
    }

    async fn recv_json(&mut self) -> Value {
        loop {
            let (opcode, payload) = self.recv_frame().await.expect("frame");
            if opcode == 1 {
                return serde_json::from_slice(&payload).expect("json");
            }
        }
    }

    async fn recv_close_code(&mut self) -> u16 {
        loop {
            let (opcode, payload) = self.recv_frame().await.expect("close frame");
            if opcode == 8 {
                assert!(payload.len() >= 2);
                return u16::from_be_bytes([payload[0], payload[1]]);
            }
        }
    }
}

#[test]
fn handoff_site_formats_domains_loopback_and_blank_pages() {
    let classifier = betake_classifier::PageClassifier::load().expect("classifier");
    assert_eq!(
        "example.com",
        handoff_site(&classifier, "https://accounts.example.com/login")
    );
    assert_eq!(
        "127.0.0.1",
        handoff_site(&classifier, "http://127.0.0.1:8080/sign-in")
    );
    assert_eq!("a blank page", handoff_site(&classifier, "about:blank"));
}

#[test]
fn not_set_up_view_refuses_handoff_and_reports_setup_status() {
    let script = Scripted::new(
        "not-set-up",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "stop", "result": null}
        ]),
    );
    scenario(&script, HandoffViewSetup::NotSetUp, |broker| async move {
        let agent = session("agent");
        let status = ok_result(&ask(&broker, agent, "status", Command::ViewStatus).await);
        assert_eq!("tailnet", text_field(&status, "mode"));
        assert_eq!("not_set_up", text_field(&status, "node"));
        assert_eq!(NODE_NOT_SET_UP, text_field(&status, "unavailable"));
        assert!(text_field(&status, "report").contains("node: not_set_up"));

        let opened = ok_result(
            &ask(
                &broker,
                agent,
                "new",
                Command::TabNew {
                    private: false,
                    url: None,
                },
            )
            .await,
        );
        assert_eq!("tab-1", text_field(&opened, "tab_id"));

        let refused = ask(
            &broker,
            agent,
            "handoff",
            Command::TabHandoff {
                tab: None,
                reason: JsonString::from("Sign in"),
                timeout_ms: Integer::from(60_000_i64),
            },
        )
        .await;
        let (code, detail) = err_code(&refused);
        assert_eq!("unsupported_operation", code);
        assert!(detail.contains("betake setup"), "{detail}");
    });
}

#[test]
fn handoff_custody_blocks_tab_allows_other_tabs_and_guards_active_person() {
    let script = Scripted::new(
        "custody",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            created("tab-2", "https://other.example.com/", "Other"),
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_url", "result": "https://other.example.com/"},
            {"operation": "get_url", "result": "https://accounts.example.com/home"},
            {"operation": "get_title", "result": "Account"},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t2",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "sel1",
                    Command::TabSelect {
                        tab: JsonString::from("tab-1"),
                    },
                )
                .await,
            );

            let started = ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in with your password"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            let link = text_field(&started, "link");
            let token = view.last().token().to_owned();
            assert_eq!(43, token.len());
            assert!(link.contains(&token));
            assert_eq!(Some(&Wire::Bool(false)), started.get("viewing"));

            let repeated = ok_result(
                &ask(
                    &broker,
                    agent,
                    "h2",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in with your password"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            assert_eq!(Some(&Wire::Bool(true)), repeated.get("already_handed_over"));
            assert_eq!(link, text_field(&repeated, "link"));

            let blocked = ask(&broker, agent, "url1", Command::PageGetUrl { tab: None }).await;
            let (code, detail) = err_code(&blocked);
            assert_eq!("tab_handed_over", code);
            assert!(detail.contains("betake takeback"), "{detail}");

            let other = ok_result(
                &ask(
                    &broker,
                    agent,
                    "url2",
                    Command::PageGetUrl {
                        tab: Some(JsonString::from("tab-2")),
                    },
                )
                .await,
            );
            assert_eq!("https://other.example.com/", text_field(&other, "url"));

            let active = view.last();
            active.note_input(broker.clock.monotonic());
            let too_soon = ask(
                &broker,
                agent,
                "tb-early",
                Command::TabTakeBack { tab: None },
            )
            .await;
            let (code, detail) = err_code(&too_soon);
            assert_eq!("tab_handed_over", code);
            assert!(detail.contains("5 seconds"), "{detail}");

            advance(&broker, 4_500_000).await;
            let still_soon = ask(
                &broker,
                agent,
                "tb-still",
                Command::TabTakeBack { tab: None },
            )
            .await;
            assert_eq!("tab_handed_over", err_code(&still_soon).0);

            advance(&broker, 500_000).await;
            let back =
                ok_result(&ask(&broker, agent, "tb-ok", Command::TabTakeBack { tab: None }).await);
            assert_eq!("taken_back", text_field(&back, "outcome"));
            assert_eq!(
                "https://accounts.example.com/home",
                text_field(&back, "url")
            );
            assert_eq!("Account", text_field(&back, "title"));
            assert_eq!(vec![token.clone()], *view.revoked.borrow());

            let tab1 = TabId::parse("tab-1").expect("tab id");
            let blind = broker.check_after_handoff(agent, tab1, Operation::PageClick, false);
            assert_eq!(
                Some(ErrorCode::BrowserStateChanged),
                blind.err().map(|error| error.code())
            );
            assert!(
                broker
                    .check_after_handoff(agent, tab1, Operation::PageClick, true)
                    .is_ok()
            );
            broker.note_page_seen(agent, tab1, Operation::PageSnapshot, true);
            assert_eq!(
                Some(ErrorCode::BrowserStateChanged),
                broker
                    .check_after_handoff(agent, tab1, Operation::PageClick, false)
                    .err()
                    .map(|error| error.code())
            );
            broker.note_page_seen(agent, tab1, Operation::PageSnapshot, false);
            assert!(
                broker
                    .check_after_handoff(agent, tab1, Operation::PageClick, false)
                    .is_ok()
            );

            let logs = ok_result(
                &ask(
                    &broker,
                    agent,
                    "logs",
                    Command::LogsList(betake_core::LogSelection {
                        failed: false,
                        since_ms: Some(Integer::from(3_600_000_i64)),
                        operation: None,
                        before_sequence: None,
                        full: true,
                    }),
                )
                .await,
            );
            assert!(!format!("{logs:?}").contains(&token));
        },
    );
}

#[test]
fn handoff_timeout_suppresses_idle_stop_and_reports_once() {
    let script = Scripted::new(
        "timeout",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_title", "result": "Sign in"},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(2_400_000_i64),
                    },
                )
                .await,
            );
            let idle_us = IDLE_STOP.as_micros();
            advance(&broker, idle_us + 1_000_000).await;
            settle(&broker).await;
            assert!(broker.handoffs.any_open());

            let remaining_us = 2_400_000_000_u64.saturating_sub(idle_us);
            advance(&broker, remaining_us).await;
            settle(&broker).await;
            assert!(!broker.handoffs.any_open());

            let back =
                ok_result(&ask(&broker, agent, "tb1", Command::TabTakeBack { tab: None }).await);
            assert_eq!("timed_out", text_field(&back, "outcome"));

            let again = ask(&broker, agent, "tb2", Command::TabTakeBack { tab: None }).await;
            assert_eq!("not_found", err_code(&again).0);
        },
    );
}

#[test]
fn closing_handed_over_tab_ends_handoff_as_closed_and_fallback_warns_once() {
    let script = Scripted::new(
        "close-and-fallback",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_url", "result": SIGN_IN_URL, "repeat": true},
            {"operation": "get_title", "result": "Sign in", "repeat": true},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            view.last().view_fell_back(ViewFallback::NoCandidates);

            let listed1 = ask(&broker, agent, "l1", Command::TabList).await;
            ok_result(&listed1);
            assert_eq!(1, listed1.terminal.warnings.len());
            assert_eq!(
                Some("handoff_view_fell_back"),
                listed1.terminal.warnings[0]
                    .code
                    .text()
                    .to_utf8()
                    .as_deref()
            );

            let listed2 = ask(&broker, agent, "l2", Command::TabList).await;
            ok_result(&listed2);
            assert!(listed2.terminal.warnings.is_empty());

            broker
                .handoffs
                .end_matching(|_, tab| tab == TabId::parse("tab-1").expect("tab"));
            broker.handoffs.settle().await;
            let back =
                ok_result(&ask(&broker, agent, "tb", Command::TabTakeBack { tab: None }).await);
            assert_eq!("closed", text_field(&back, "outcome"));
        },
    );
}

#[test]
fn loopback_http_routes_security_headers_and_refusals_match_contract() {
    run_local(async {
        let clock = Clock::system();
        let driver = FakeDriver::new();
        let view = LoopbackView::new(driver as Rc<dyn HandoffDriver>, clock.clone());
        view.start();
        let handoff = ActiveHandoff::for_test(
            TabId::parse("tab-1").expect("tab"),
            "example.com",
            "Sign in",
            &clock,
        );
        let link = view
            .admit(Rc::clone(&handoff))
            .await
            .expect("admit")
            .expect("link");
        assert!(view.serving());
        let (authority, path_tail) = parse_authority(&link);
        let base_path = format!("/{path_tail}");

        let (status, headers, body) = raw_http(
            authority,
            &format!("GET {base_path} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
        )
        .await;
        assert_eq!(200, status);
        assert!(String::from_utf8_lossy(&body).contains("viewer.js"));
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(Some("no-store"), header("cache-control"));
        assert_eq!(Some("no-referrer"), header("referrer-policy"));
        assert_eq!(Some("nosniff"), header("x-content-type-options"));
        assert_eq!(Some("DENY"), header("x-frame-options"));
        assert_eq!(Some("same-origin"), header("cross-origin-opener-policy"));
        assert_eq!(Some("same-origin"), header("cross-origin-resource-policy"));
        assert!(
            header("content-security-policy")
                .expect("csp")
                .contains(&format!("connect-src 'self' ws://{authority}"))
        );

        for (asset, content_type) in [
            ("viewer.js", "text/javascript; charset=utf-8"),
            ("input.js", "text/javascript; charset=utf-8"),
            ("viewer.css", "text/css; charset=utf-8"),
        ] {
            let (status, headers, body) = raw_http(
                authority,
                &format!("GET {base_path}{asset} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
            )
            .await;
            assert_eq!(200, status, "{asset}");
            assert!(!body.is_empty(), "{asset}");
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| k == "content-type" && v == content_type)
            );
        }

        let (misdirected, _, _) = raw_http(
            authority,
            &format!("GET {base_path} HTTP/1.1\r\nHost: evil.example:80\r\n\r\n"),
        )
        .await;
        assert_eq!(421, misdirected);

        let (method_not_allowed, _, _) = raw_http(
            authority,
            &format!("POST {base_path} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
        )
        .await;
        assert_eq!(405, method_not_allowed);

        let (not_found, _, _) = raw_http(
            authority,
            &format!("GET /h/wrong-token/ HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
        )
        .await;
        assert_eq!(404, not_found);

        let ws_path = format!("{base_path}ws");
        let wrong_origin =
            WsClient::connect(authority, &ws_path, Some("https://evil.example")).await;
        assert_eq!(Some(403), wrong_origin.err());

        let bad_viewer =
            WsClient::connect(authority, &format!("{ws_path}?viewer=not-hex"), None).await;
        assert_eq!(Some(400), bad_viewer.err());

        let (bad_ws, _, _) = raw_http(
            authority,
            &format!(
                "GET {ws_path} HTTP/1.1\r\nHost: {authority}\r\nOrigin: http://{authority}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(400, bad_ws);

        let second = ActiveHandoff::for_test(
            TabId::parse("tab-2").expect("tab"),
            "example.com",
            "Keep listener up",
            &clock,
        );
        let _ = view.admit(Rc::clone(&second)).await.expect("admit second");
        view.revoke(&handoff).await;
        let (gone, _, _) = raw_http(
            authority,
            &format!("GET {base_path} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
        )
        .await;
        assert_eq!(404, gone);
        view.revoke(&second).await;
        assert!(!view.serving());
        assert!(TcpStream::connect(authority).await.is_err());
        view.close().await;
        assert!(!view.serving());
    });
}

#[test]
fn loopback_websocket_handles_frames_replacement_input_limits_and_window_fit() {
    run_local(async {
        let clock = Clock::system();
        let fake = FakeDriver::new();
        *fake.room.borrow_mut() = Some(WindowRoom {
            normal: WindowSize {
                width: 1440,
                height: 900,
            },
            chrome: WindowSize {
                width: 0,
                height: 86,
            },
            available_height: 1004,
        });
        *fake.focused.borrow_mut() = Some(FocusedField {
            editable: true,
            password: true,
            rect: None,
            caret: None,
            login: LoginRole::CurrentPassword,
            paired: false,
        });
        let view = LoopbackView::with_grace(
            Rc::clone(&fake) as Rc<dyn HandoffDriver>,
            clock.clone(),
            Span::from_millis(50),
        );
        view.start();
        let tab = TabId::parse("tab-1").expect("tab");
        let handoff = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let link = view
            .admit(Rc::clone(&handoff))
            .await
            .expect("admit")
            .expect("link");
        let (authority, path_tail) = parse_authority(&link);
        let ws_path = format!("/{path_tail}ws");

        let (mut viewer_a, accept) = WsClient::connect_with_key(
            authority,
            &format!("{ws_path}?viewer={VIEWER_A}"),
            None,
            "dGhlIHNhbXBsZSBub25jZQ==",
        )
        .await
        .expect("ws a");
        assert_eq!("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", accept);
        let hello = viewer_a.recv_json().await;
        assert_eq!("handoff", hello["type"]);
        assert_eq!("example.com", hello["site"]);
        assert_eq!("Sign in", hello["reason"]);

        let (opcode, frame_bytes) = viewer_a.recv_frame().await.expect("binary frame");
        assert_eq!(2, opcode);
        assert_eq!(
            320,
            u32::from_be_bytes([
                frame_bytes[0],
                frame_bytes[1],
                frame_bytes[2],
                frame_bytes[3]
            ])
        );
        assert_eq!(
            200,
            u32::from_be_bytes([
                frame_bytes[4],
                frame_bytes[5],
                frame_bytes[6],
                frame_bytes[7]
            ])
        );
        assert_eq!(
            b"\xff\xd8FAKEJPEG\xff\xd9",
            frame_bytes.get(8..).expect("jpeg")
        );

        viewer_a.send_masked(true, 0, 9, b"ping").await;
        let (pong_op, pong_body) = viewer_a.recv_frame().await.expect("pong");
        assert_eq!(10, pong_op);
        assert_eq!(b"ping", pong_body.as_slice());

        viewer_a
            .send_text(r#"{"type":"area","width":475,"height":605}"#)
            .await;
        viewer_a.send_text(r#"{"type":"tap","x":12,"y":34}"#).await;
        let field = viewer_a.recv_json().await;
        assert_eq!("field", field["type"]);
        assert_eq!(true, field["editable"]);
        assert_eq!(true, field["password"]);

        viewer_a
            .send_text(r#"{"type":"keydown","key":"Shift"}"#)
            .await;
        viewer_a
            .send_text(r#"{"type":"history","direction":"back"}"#)
            .await;
        let longest_paste = "\u{1F511}".repeat(MAX_PASTE_CHARS);
        let paste_json = json!({"type": "paste", "text": longest_paste}).to_string();
        let paste_bytes = paste_json.as_bytes();
        let split_at = 65_536;
        let first_part = paste_bytes.get(..split_at).expect("first paste fragment");
        let rest_part = paste_bytes.get(split_at..).expect("rest paste fragment");
        viewer_a.send_masked(false, 0, 1, first_part).await;
        viewer_a.send_masked(true, 0, 9, b"mid").await;
        loop {
            let (mid_op, mid_body) = viewer_a.recv_frame().await.expect("mid pong");
            if mid_op == 10 && mid_body.as_slice() == b"mid" {
                break;
            }
        }
        viewer_a.send_masked(true, 0, 0, rest_part).await;
        viewer_a.send_masked(true, 0, 9, b"sync").await;
        loop {
            let (sync_op, sync_body) = viewer_a.recv_frame().await.expect("sync pong");
            if sync_op == 10 && sync_body.as_slice() == b"sync" {
                break;
            }
        }
        let pasted = DriverCall::Input(tab, format!("paste:{longest_paste}"));
        for _ in 0..64 {
            let forwarded = {
                let calls = fake.calls.borrow();
                calls.contains(&DriverCall::History(tab, HistoryDirection::Back))
                    && calls.contains(&pasted)
            };
            if forwarded {
                break;
            }
            tokio::task::yield_now().await;
        }

        let (mut viewer_b, _) =
            WsClient::connect(authority, &format!("{ws_path}?viewer={VIEWER_B}"), None)
                .await
                .expect("ws b");
        let replaced_msg = viewer_a.recv_json().await;
        assert_eq!("replaced", replaced_msg["type"]);
        assert_eq!(4002, viewer_a.recv_close_code().await);
        let hello_b = viewer_b.recv_json().await;
        assert_eq!("handoff", hello_b["type"]);

        let (mut superseded, _) =
            WsClient::connect(authority, &format!("{ws_path}?viewer={VIEWER_A}"), None)
                .await
                .expect("superseded");
        assert_eq!("replaced", superseded.recv_json().await["type"]);
        assert_eq!(4002, superseded.recv_close_code().await);

        let (mut oversize, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("oversize");
        let _ = oversize.recv_json().await;
        oversize
            .send_masked(true, 0, 1, &vec![b'a'; MESSAGE_BYTES + 1])
            .await;
        assert_eq!(1009, oversize.recv_close_code().await);

        let (mut fragmented_oversize, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("fragmented oversize");
        let _ = fragmented_oversize.recv_json().await;
        let half = (MESSAGE_BYTES / 2) + 1;
        fragmented_oversize
            .send_masked(false, 0, 1, &vec![b'a'; half])
            .await;
        fragmented_oversize
            .send_masked(true, 0, 0, &vec![b'b'; half])
            .await;
        assert_eq!(1009, fragmented_oversize.recv_close_code().await);

        let (mut stray_cont, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("stray continuation");
        let _ = stray_cont.recv_json().await;
        stray_cont.send_masked(true, 0, 0, b"stray").await;
        assert_eq!(1002, stray_cont.recv_close_code().await);

        let (mut frag_control, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("fragmented control");
        let _ = frag_control.recv_json().await;
        frag_control.send_masked(false, 0, 9, b"ping").await;
        assert_eq!(1002, frag_control.recv_close_code().await);

        let (mut unmasked, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("unmasked");
        let _ = unmasked.recv_json().await;
        unmasked.send_unmasked(1, b"{}").await;
        assert_eq!(1002, unmasked.recv_close_code().await);

        let (mut binary_client, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("binary");
        let _ = binary_client.recv_json().await;
        binary_client.send_masked(true, 0, 2, b"bin").await;
        assert_eq!(1003, binary_client.recv_close_code().await);

        let (mut bad_utf8, _) = WsClient::connect(authority, &ws_path, None)
            .await
            .expect("bad utf8");
        let _ = bad_utf8.recv_json().await;
        bad_utf8.send_masked(true, 0, 1, &[0xff, 0xfe]).await;
        assert_eq!(1002, bad_utf8.recv_close_code().await);

        view.revoke(&handoff).await;
        view.close().await;

        let calls = fake.calls.borrow();
        assert!(calls.contains(&DriverCall::Input(tab, "tap:12:34".to_owned())));
        assert!(calls.contains(&pasted));
        assert!(calls.contains(&DriverCall::Input(tab, "key:Shift:true".to_owned())));
        assert!(calls.contains(&DriverCall::Input(tab, "key:Shift:false".to_owned())));
        assert!(calls.contains(&DriverCall::History(tab, HistoryDirection::Back)));
        assert!(calls.contains(&DriverCall::WindowSize(
            tab,
            Some(WindowSize {
                width: 600,
                height: 840,
            })
        )));
        assert_eq!(
            Some(&DriverCall::WindowSize(tab, None)),
            calls
                .iter()
                .rev()
                .find(|call| matches!(call, DriverCall::WindowSize(..)))
        );
        assert!(calls.contains(&DriverCall::StreamStart(tab)));
        assert!(calls.contains(&DriverCall::StreamStop(tab)));
    });
}

#[test]
fn window_fit_respects_grace_and_restores_on_end() {
    run_local(async {
        let clock = Clock::controllable();
        let fake = FakeDriver::new();
        *fake.room.borrow_mut() = Some(WindowRoom {
            normal: WindowSize {
                width: 1440,
                height: 900,
            },
            chrome: WindowSize {
                width: 0,
                height: 86,
            },
            available_height: 1004,
        });
        let tab = TabId::parse("tab-1").expect("tab");
        let fit = WindowFit::new(
            Rc::clone(&fake) as Rc<dyn HandoffDriver>,
            clock.clone(),
            tab,
            VIEWER_GRACE_SPAN,
        );
        fit.report(ViewerArea::parse(r#"{"type":"area","width":475,"height":605}"#).expect("area"));
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(
            Some(WindowSize {
                width: 600,
                height: 840,
            }),
            fit.applied()
        );
        fit.viewer_gone();
        let controls = clock.controls().expect("controls");
        controls
            .answer(ClockCommand::Advance {
                us: ClockStep::new(15_000_000).expect("step"),
            })
            .await;
        assert_eq!(
            Some(WindowSize {
                width: 600,
                height: 840,
            }),
            fit.applied()
        );
        controls
            .answer(ClockCommand::Advance {
                us: ClockStep::new(46_000_000).expect("step"),
            })
            .await;
        assert_eq!(None, fit.applied());
        fit.restore().await;
        assert_eq!(
            Some(&DriverCall::WindowSize(tab, None)),
            fake.calls.borrow().last()
        );
    });
}

#[test]
fn viewer_replaced_while_opening_frame_stream_receives_replaced_and_4002() {
    struct BlockingOpenDriver {
        opened_started: Rc<Notify>,
        block_first: Cell<bool>,
    }

    impl HandoffDriver for BlockingOpenDriver {
        fn open_frame_stream(
            &self,
            _tab_id: TabId,
        ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
            let block = self.block_first.replace(false);
            let started = Rc::clone(&self.opened_started);
            Box::pin(async move {
                if block {
                    started.notify_waiters();
                    std::future::pending::<()>().await;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let _ = tx.send(StreamItem::Frame(Frame {
                    width: 320,
                    height: 200,
                    jpeg: Bytes::from_static(b"\xff\xd8OK\xff\xd9"),
                }));
                Ok(Box::new(FakeStream { rx, on_close: None }) as Box<dyn StreamHandle>)
            })
        }

        fn open_encoded_stream(
            &self,
            _tab_id: TabId,
            _codec: EncodedCodec,
            _stills: bool,
            _profile: EncodedProfile,
            _bitrate: Option<i64>,
        ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
            Box::pin(async { Err(EngineError::Lost) })
        }

        fn stream_control(
            &self,
            _tab_id: TabId,
            _bitrate: Option<i64>,
            _max_fps: Option<i64>,
            _keyframe: bool,
        ) -> BoxFuture<'_, Result<(), EngineError>> {
            Box::pin(async { Ok(()) })
        }

        fn forward_input(
            &self,
            _tab_id: TabId,
            _input: ForwardedInput,
        ) -> BoxFuture<'_, Result<bool, EngineError>> {
            Box::pin(async { Ok(true) })
        }

        fn focused_field(
            &self,
            _tab_id: TabId,
        ) -> BoxFuture<'_, Result<FocusedField, EngineError>> {
            Box::pin(async {
                Ok(FocusedField {
                    editable: false,
                    password: false,
                    rect: None,
                    caret: None,
                    login: LoginRole::None,
                    paired: false,
                })
            })
        }

        fn traverse_history(
            &self,
            _tab_id: TabId,
            _direction: HistoryDirection,
        ) -> BoxFuture<'_, Result<(), EngineError>> {
            Box::pin(async { Ok(()) })
        }

        fn window_room(
            &self,
            _tab_id: TabId,
        ) -> BoxFuture<'_, Result<Option<WindowRoom>, EngineError>> {
            Box::pin(async { Ok(None) })
        }

        fn size_window(
            &self,
            _tab_id: TabId,
            _size: Option<WindowSize>,
        ) -> BoxFuture<'_, Result<(), EngineError>> {
            Box::pin(async { Ok(()) })
        }
    }

    run_local(async {
        let clock = Clock::system();
        let opened_started = Rc::new(Notify::new());
        let driver = Rc::new(BlockingOpenDriver {
            opened_started: Rc::clone(&opened_started),
            block_first: Cell::new(true),
        });
        let view = LoopbackView::new(driver as Rc<dyn HandoffDriver>, clock.clone());
        let tab = TabId::parse("tab-1").expect("tab");
        let handoff = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let link = view
            .admit(Rc::clone(&handoff))
            .await
            .expect("admit")
            .expect("link");
        let (authority, path_tail) = parse_authority(&link);
        let ws_path = format!("/{path_tail}ws");

        let wait_open = opened_started.notified();
        let (mut viewer_a, _) =
            WsClient::connect(authority, &format!("{ws_path}?viewer={VIEWER_A}"), None)
                .await
                .expect("ws a");
        let _ = viewer_a.recv_json().await;
        wait_open.await;

        let (mut viewer_b, _) =
            WsClient::connect(authority, &format!("{ws_path}?viewer={VIEWER_B}"), None)
                .await
                .expect("ws b");
        assert_eq!("replaced", viewer_a.recv_json().await["type"]);
        assert_eq!(4002, viewer_a.recv_close_code().await);
        assert_eq!("handoff", viewer_b.recv_json().await["type"]);

        view.close().await;
    });
}

#[test]
fn returning_from_handoff_invalidates_refs_and_blocks_blind_reload_until_snapshot() {
    let entries = json!([
        {"kind": "node", "depth": 0, "role": "button", "name": "Continue", "states": [],
         "target": "t-continue", "interactive": true}
    ]);
    let script = Scripted::able(
        "return-invalidates-refs",
        &["core", "observe", "downloads"],
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true},
            {"operation": "capture", "result": {"url": SIGN_IN_URL, "document": {"entries": entries}}},
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_url", "result": "https://accounts.example.com/home"},
            {"operation": "get_title", "result": "Account"},
            {"operation": "capture", "result": {"url": "https://accounts.example.com/home", "document": {"entries": entries}}},
            {"operation": "reload", "result": {"tab_id": "tab-1", "url": "https://accounts.example.com/home", "title": "Account"}},
            {"operation": "settle", "result": null, "repeat": true},
            {"operation": "shown_file", "result": null, "repeat": true},
            {"operation": "take_downloads", "result": [], "repeat": true},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            let before = ok_result(
                &ask(
                    &broker,
                    agent,
                    "snap1",
                    Command::PageSnapshot {
                        tab: None,
                        scope: None,
                        interactive: false,
                        full: false,
                    },
                )
                .await,
            );
            assert!(text_field(&before, "content").contains("[ref=e1]"));

            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            ok_result(&ask(&broker, agent, "tb1", Command::TabTakeBack { tab: None }).await);

            let stale = ask(
                &broker,
                agent,
                "get1",
                Command::PageInspect {
                    tab: None,
                    reference: JsonString::from("@e1"),
                    inspection: Inspection::Text,
                    full: false,
                },
            )
            .await;
            assert_eq!("stale_ref", err_code(&stale).0);

            let blind = ask(&broker, agent, "rel1", Command::PageReload { tab: None }).await;
            assert_eq!("browser_state_changed", err_code(&blind).0);

            let after = ok_result(
                &ask(
                    &broker,
                    agent,
                    "snap2",
                    Command::PageSnapshot {
                        tab: None,
                        scope: None,
                        interactive: false,
                        full: false,
                    },
                )
                .await,
            );
            assert!(text_field(&after, "content").contains("[ref=e2]"));

            ok_result(&ask(&broker, agent, "rel2", Command::PageReload { tab: None }).await);
        },
    );
}

#[test]
fn returning_from_handoff_forgets_looks_and_only_a_whole_look_lifts_the_point_guard() {
    let entries = json!([
        {"kind": "node", "depth": 0, "role": "button", "name": "Continue", "states": [],
         "target": "t-continue", "interactive": true}
    ]);
    let white = "89504e470d0a1a0a0000000d4948445200000010000000100802000000909168360000001449444154789c63f84f226018d530aa61f86a0000afadfd1fbd3c47f10000000049454e44ae426082";
    let script = Scripted::able(
        "return-forgets-looks",
        &["core", "observe", "input", "dialogs", "view", "downloads"],
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true},
            {"operation": "capture", "repeat": true,
             "result": {"url": SIGN_IN_URL, "document": {"entries": entries}}},
            {"operation": "capture_view", "repeat": true,
             "result": {"png": 0, "width": 16, "height": 16, "marks": [null],
                        "clickables": [], "origin": {"x": 0, "y": 0},
                        "scroll": {"x": 0, "y": 0}, "media": [], "redactions": []},
             "attachments_hex": [white]},
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_url", "result": "https://accounts.example.com/home"},
            {"operation": "get_title", "result": "Account"},
            {"operation": "geometry", "repeat": true,
             "result": {"scroll": {"x": 0, "y": 0}, "viewport": null, "placements": [
                 {"box": {"x": 0, "y": 0, "width": 10, "height": 10}, "view": {"x": 0, "y": 0},
                  "scrolled_within": {"x": 0, "y": 0}, "shown": true}]}},
            {"operation": "click_at", "result": null, "repeat": true},
            {"operation": "find", "repeat": true,
             "result": [{"role": "button", "name": "Continue", "target": "t-continue",
                         "text": null, "name_mismatch": false}]},
            {"operation": "hold_dialogs", "result": null, "repeat": true},
            {"operation": "release_dialogs", "result": null, "repeat": true},
            {"operation": "capture_pixels", "result": null, "repeat": true},
            {"operation": "await_download", "result": {"started": false, "loading": null}, "repeat": true},
            {"operation": "settle", "result": null, "repeat": true},
            {"operation": "shown_file", "result": null, "repeat": true},
            {"operation": "take_downloads", "result": [], "repeat": true},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    let look = || Command::PageImage {
        tab: None,
        imaging: betake_core::actions::Imaging::Look {
            reference: None,
            region: None,
        },
    };
    let at_point = || Command::PageInput {
        tab: None,
        input: betake_core::actions::Input::Click {
            reference: None,
            at: Some(betake_core::actions::ImagePoint { x: 3, y: 4 }),
        },
    };
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "snap1",
                    Command::PageSnapshot {
                        tab: None,
                        scope: None,
                        interactive: false,
                        full: false,
                    },
                )
                .await,
            );
            ok_result(&ask(&broker, agent, "look1", look()).await);
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            ok_result(&ask(&broker, agent, "tb1", Command::TabTakeBack { tab: None }).await);

            let by_ref = ask(
                &broker,
                agent,
                "click1",
                Command::PageInput {
                    tab: None,
                    input: betake_core::actions::Input::Click {
                        reference: Some(JsonString::from("@e1")),
                        at: None,
                    },
                },
            )
            .await;
            assert_eq!("stale_ref", err_code(&by_ref).0);

            let blind = ask(&broker, agent, "point1", at_point()).await;
            assert_eq!("browser_state_changed", err_code(&blind).0);

            let named = ask(
                &broker,
                agent,
                "named1",
                Command::PageNamedInput {
                    tab: None,
                    named: betake_core::actions::NamedInput {
                        element: betake_core::actions::NamedElement {
                            role: "button".to_owned(),
                            name: "Continue".to_owned(),
                        },
                        act: betake_core::actions::NamedAct::Click,
                    },
                },
            )
            .await;
            assert_eq!("browser_state_changed", err_code(&named).0);

            let matched = ask(
                &broker,
                agent,
                "match1",
                Command::PageImage {
                    tab: None,
                    imaging: betake_core::actions::Imaging::Match {
                        boxes: vec![betake_core::actions::ImageBox {
                            x: 0,
                            y: 0,
                            width: 8,
                            height: 8,
                        }],
                        within: None,
                        loose: false,
                    },
                },
            )
            .await;
            let (code, detail) = err_code(&matched);
            assert_eq!("invalid_target", code);
            assert!(detail.contains("look"), "{detail}");

            let found = ok_result(&ask(&broker, agent, "find1", find_continue()).await);
            let Some(Wire::Array(matches)) = found.get("matches") else {
                panic!("no matches: {found:?}");
            };
            let Some(Wire::Object(first)) = matches.first() else {
                panic!("no match: {matches:?}");
            };
            let fresh = JsonString::from(text_field(first, "ref"));
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "look-ref",
                    Command::PageImage {
                        tab: None,
                        imaging: betake_core::actions::Imaging::Look {
                            reference: Some(fresh),
                            region: None,
                        },
                    },
                )
                .await,
            );
            let still = ask(&broker, agent, "point-after-ref-look", at_point()).await;
            assert_eq!("browser_state_changed", err_code(&still).0);

            ok_result(&ask(&broker, agent, "look2", look()).await);
            ok_result(&ask(&broker, agent, "point2", at_point()).await);
        },
    );
    assert_eq!(1, view_asked(&script, "click_at"));
}

fn view_asked(script: &Scripted, operation: &str) -> usize {
    std::fs::read_to_string(script.directory.join("asked-1.jsonl"))
        .expect("record")
        .lines()
        .filter(|line| {
            let message = serde_json::from_str::<Value>(line).expect("line");
            message["received"]["type"] == "request"
                && message["received"]["operation"] == operation
        })
        .count()
}

fn find_continue() -> Command {
    Command::PageFind {
        tab: None,
        lookup: betake_core::Lookup {
            kind: LookupKind::Text,
            query: "Continue".to_owned(),
            name: None,
        },
        extent: betake_observation::FindExtent::Full,
        with_url: false,
    }
}

#[test]
fn a_tab_handed_back_by_timeout_keeps_its_modal_and_forgets_its_dialog_baseline() {
    let page = json!([
        {"kind": "node", "depth": 0, "role": "button", "name": "Continue", "states": [],
         "target": "t-continue", "interactive": true},
        {"kind": "node", "depth": 0, "role": "dialog", "name": "Notice", "states": [],
         "target": "d1", "interactive": false}
    ]);
    let inside = json!([
        {"kind": "node", "depth": 0, "role": "dialog", "name": "Notice", "states": [],
         "target": "d1", "interactive": false}
    ]);
    let cover = json!({"dialogs": [{"inert_controls": 1, "escapable": true}], "inert_controls": 1});
    let script = Scripted::able(
        "handed-back-modal",
        &["core", "observe", "input", "downloads"],
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            {"operation": "inertness", "arguments": {"dialogs": []}, "result": cover},
            {"operation": "inertness", "arguments": {"dialogs": []}, "result": cover},
            {"operation": "inertness", "arguments": {"dialogs": ["d1"]}, "result": cover},
            {"operation": "inertness", "arguments": {"dialogs": ["d1"]}, "result": cover},
            {"operation": "inertness", "arguments": {"dialogs": ["d1"]},
             "result": {"dialogs": [null], "inert_controls": 0}},
            {"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true},
            {"operation": "capture", "arguments": {"target": "d1"}, "repeat": true,
             "result": {"url": SIGN_IN_URL, "document": {"entries": inside}}},
            {"operation": "capture", "repeat": true,
             "result": {"url": SIGN_IN_URL, "document": {"entries": page}}},
            {"operation": "press", "result": null},
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "get_url", "result": SIGN_IN_URL, "repeat": true},
            {"operation": "get_title", "result": "Sign in", "repeat": true},
            {"operation": "settle", "result": null, "repeat": true},
            {"operation": "shown_file", "result": null, "repeat": true},
            {"operation": "take_downloads", "result": [], "repeat": true},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    let snapshot = || Command::PageSnapshot {
        tab: None,
        scope: None,
        interactive: false,
        full: false,
    };
    let asked = &script;
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            let tab = TabId::parse("tab-1").expect("tab");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            let baseline = broker.resume_changes(agent, tab);
            broker
                .dialog_baselines
                .borrow_mut()
                .keep((agent, tab), baseline);
            advance(&broker, 61_000_000).await;
            settle(&broker).await;
            assert!(
                broker
                    .dialog_baselines
                    .borrow_mut()
                    .take((agent, tab))
                    .is_none()
            );

            let kept = ok_result(&ask(&broker, agent, "snap1", snapshot()).await);
            assert!(kept.get("modal").is_some(), "{kept:?}");
            assert!(kept.get("modal_dismissed").is_none(), "{kept:?}");
            assert_eq!(0, view_asked(asked, "press"));

            let dismissed = ok_result(&ask(&broker, agent, "snap2", snapshot()).await);
            assert!(dismissed.get("modal_dismissed").is_some(), "{dismissed:?}");
        },
    );
    assert_eq!(1, view_asked(&script, "press"));
}

#[test]
fn returning_from_handoff_forgets_recent_fetches_and_only_whole_page_read_lifts_the_guard() {
    let entries = json!([
        {"kind": "node", "depth": 0, "role": "button", "name": "Continue", "states": [],
         "target": "t-continue", "interactive": true}
    ]);
    let long_article = "Article text for recent fetch cache verification. ".repeat(15);
    let script = Scripted::able(
        "return-forgets-fetches-and-read-lifts",
        &[
            "core",
            "observe",
            "input",
            "dialogs",
            "downloads",
            "page_script",
            "page_signals",
        ],
        &json!([
            {"operation": "start", "result": null},
            created("tab-1", SIGN_IN_URL, "Sign in"),
            created("tab-2", "about:blank", ""),
            {"operation": "navigate", "result": {"tab_id": "tab-2", "url": "https://example.org/post", "title": "Post"}},
            {"operation": "read_current_page_signals", "repeat": true,
             "result": {"url": "https://example.org/post", "title": "Post", "status": 200,
                        "frame_urls": [], "shown_frame_urls": [], "cookie_names": [], "abck_state": "absent",
                        "body_prefix": "Article", "body_length": 500, "link_count": 1,
                        "control_count": 0, "content_type": "text/html"}},
            {"operation": "run_page_script",
             "result": {"title": "Post", "text": long_article, "coverage": 0.9}},
            {"operation": "get_title", "result": "Post"},
            {"operation": "get_url", "result": "https://example.org/post"},
            {"operation": "close_tab", "result": null},
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "get_url", "result": "https://accounts.example.com/home"},
            {"operation": "get_title", "result": "Account"},
            created("tab-3", "about:blank", ""),
            {"operation": "navigate", "result": {"tab_id": "tab-3", "url": "https://example.org/post", "title": "Post"}},
            {"operation": "run_page_script",
             "result": {"title": "Post", "text": long_article, "coverage": 0.9}},
            {"operation": "get_title", "result": "Post"},
            {"operation": "get_url", "result": "https://example.org/post"},
            {"operation": "close_tab", "result": null},
            {"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true},
            {"operation": "find", "repeat": true,
             "result": [{"role": "button", "name": "Continue", "target": "t-continue",
                         "text": null, "name_mismatch": false}]},
            {"operation": "capture", "repeat": true,
             "result": {"url": "https://accounts.example.com/home", "document": {"entries": entries}}},
            {"operation": "read_rendered_text", "repeat": true,
             "result": {"parts": [{"kind": "text", "text": "Account dashboard"}]}},
            {"operation": "run_page_script", "repeat": true,
             "result": {"text": 17, "main": 17, "complete": true, "changed": false,
                        "loading": false, "loadedMs": 100}},
            {"operation": "reload",
             "result": {"tab_id": "tab-1", "url": "https://accounts.example.com/home", "title": "Account"}},
            {"operation": "settle", "result": null, "repeat": true},
            {"operation": "shown_file", "result": null, "repeat": true},
            {"operation": "take_downloads", "result": [], "repeat": true},
            {"operation": "stop", "result": null}
        ]),
    );
    let view = Rc::new(StubView::default());
    let fetch_url = betake_values::CanonicalUrl::parse("https://example.org/post").expect("url");
    scenario(
        &script,
        HandoffViewSetup::Custom(Rc::clone(&view) as Rc<dyn HandoffView>),
        |broker| async move {
            let agent = session("agent");
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "t1",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "f1",
                    Command::WebFetch {
                        urls: vec![fetch_url.clone()],
                        from_byte: 0,
                        full: false,
                        find: None,
                        private: false,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "h1",
                    Command::TabHandoff {
                        tab: None,
                        reason: JsonString::from("Sign in"),
                        timeout_ms: Integer::from(60_000_i64),
                    },
                )
                .await,
            );
            ok_result(&ask(&broker, agent, "tb1", Command::TabTakeBack { tab: None }).await);

            let refetched = ok_result(
                &ask(
                    &broker,
                    agent,
                    "f2",
                    Command::WebFetch {
                        urls: vec![fetch_url],
                        from_byte: 0,
                        full: false,
                        find: None,
                        private: false,
                    },
                )
                .await,
            );
            let Some(betake_protocol::Value::Array(pages)) = refetched.get("pages") else {
                panic!("pages");
            };
            let betake_protocol::Value::Object(page) = &pages[0] else {
                panic!("page");
            };
            assert_eq!(None, page.get("loaded_seconds_ago"));

            let blocked = ask(&broker, agent, "reload1", Command::PageReload { tab: None }).await;
            assert_eq!("browser_state_changed", err_code(&blocked).0);

            ok_result(
                &ask(
                    &broker,
                    agent,
                    "find1",
                    Command::PageFind {
                        tab: None,
                        lookup: betake_core::Lookup {
                            kind: LookupKind::Role,
                            query: "button".to_owned(),
                            name: None,
                        },
                        extent: betake_observation::FindExtent::Full,
                        with_url: false,
                    },
                )
                .await,
            );
            ok_result(
                &ask(
                    &broker,
                    agent,
                    "read-scoped",
                    Command::PageRead {
                        tab: None,
                        scope: Some(JsonString::from("@e1")),
                        full: false,
                    },
                )
                .await,
            );
            let still_blocked = ask(
                &broker,
                agent,
                "reload-still",
                Command::PageReload { tab: None },
            )
            .await;
            assert_eq!("browser_state_changed", err_code(&still_blocked).0);

            ok_result(
                &ask(
                    &broker,
                    agent,
                    "read1",
                    Command::PageRead {
                        tab: None,
                        scope: None,
                        full: false,
                    },
                )
                .await,
            );
            ok_result(&ask(&broker, agent, "reload2", Command::PageReload { tab: None }).await);
        },
    );
    assert_eq!(1, view_asked(&script, "reload"));
}
