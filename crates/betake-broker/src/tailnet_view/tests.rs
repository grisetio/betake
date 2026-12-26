use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::Rc;

use betake_adapter_protocol::types::{
    AdapterError, EncodedCodec, EncodedHeader, EncodedMessage, EncodedProfile, EncodedUnit, Frame,
    Rectangle,
};
use betake_adapter_protocol::{Bytes, FiniteF64};
use betake_core::handoff::adapter::{
    FocusedField, ForwardedInput, HistoryDirection, LoginRole, WindowRoom, WindowSize,
};
use betake_core::handoff_machine::ViewAccess;
use betake_core::{Command, SessionId, SessionValue, SupervisionPolicy, TabId, Wall};
use betake_firefox::wire::frame::{
    Frame as PipeFrame, FrameDecoder, encode_binary, encode_message,
};
use betake_firefox::wire::json::{Json as WireJson, Object as WireObject};
use betake_protocol::{ClockCommand, JsonString, Outcome, RequestId, Value as Wire};
use betake_registry::Operation;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::runtime::Builder;
use tokio::sync::{Notify, mpsc};
use tokio::task::LocalSet;

use crate::adapter_client::EngineError;
use crate::broker::{Admitted, Broker, BrowserSetup, HandoffViewSetup, Submitted};
use crate::clock::Clock;
use crate::engine::{Launcher, StreamItem};
use crate::handoff::driver::{BoxFuture, HandoffDriver, StreamHandle};
use crate::handoff::{ActiveHandoff, HandoffView, ViewError};
use crate::identity::random_uuid;
use crate::recorder::Recorder;
use crate::requests::Recorded;
use crate::security::Security;
use crate::tailnet_view::{
    BitrateCaps, HelperConnection, HelperProcess, HelperSpawner, MIN_ENCODED_BITRATE,
    NODE_KEY_EXPIRED, NODE_NEEDS_LOGIN, NODE_NEEDS_SETUP, NODE_NOT_SET_UP, NODE_OFFLINE,
    NODE_TAGGED, NodeReport, NodeState, SETUP_POLL, STATE_UNSAFE, SpawnError, TAILNET_LOCK_FILE,
    TAILNET_STATE_FILE, TailnetNotSetUp, TailnetView, check_state_directory, helper_spawner,
    is_setup_finished,
};
use crate::usage::ClientUsage;

const HOST: &str = "betake.tail1234.ts.net";
const SIGN_IN_URL: &str = "https://accounts.example.com/login";

fn run_local<Done: std::future::Future<Output = ()>>(future: Done) {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("runtime");
    LocalSet::new().block_on(&runtime, future);
}

#[expect(
    clippy::disallowed_methods,
    reason = "tests wait briefly on real-time pipe/subprocess I/O between tasks"
)]
async fn wait_until(mut ready: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ready() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("condition was not met in time");
}

struct FakeProcess {
    done: Rc<Notify>,
    exited: Cell<bool>,
}

impl FakeProcess {
    fn new() -> Self {
        Self {
            done: Rc::new(Notify::new()),
            exited: Cell::new(false),
        }
    }

    fn finish(&self) {
        self.exited.set(true);
        self.done.notify_waiters();
    }
}

impl HelperProcess for FakeProcess {
    fn wait(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            if !self.exited.get() {
                self.finish();
            }
        })
    }

    fn start_kill(&mut self) {
        self.finish();
    }
}

struct FakeHelper {
    pipe: DuplexStream,
    decoder: FrameDecoder,
}

impl FakeHelper {
    async fn send(&mut self, object: &WireObject) {
        let bytes = encode_message(object).expect("encode");
        self.pipe.write_all(&bytes).await.expect("write");
        self.pipe.flush().await.expect("flush");
    }

    async fn next_frame(&mut self) -> Option<PipeFrame> {
        loop {
            if let Some(frame) = self.decoder.next_frame().expect("decode") {
                return Some(frame);
            }
            let mut chunk = vec![0_u8; 64 * 1024];
            let read = self.pipe.read(&mut chunk).await.expect("read");
            if read == 0 {
                return None;
            }
            self.decoder.push(chunk.get(..read).expect("chunk"));
        }
    }

    async fn expect_message(&mut self, kind: &str) -> WireObject {
        loop {
            match self.next_frame().await {
                Some(PipeFrame::Message(message)) => {
                    if matches!(message.get("type"), Some(WireJson::String(found)) if found == kind)
                    {
                        return message;
                    }
                }
                Some(PipeFrame::Binary(_)) => {}
                None => panic!("helper pipe closed before {kind}"),
            }
        }
    }

    async fn expect_media(&mut self) -> (WireObject, Vec<u8>) {
        loop {
            match self.next_frame().await {
                Some(PipeFrame::Binary(binary)) => {
                    if matches!(binary.header.get("type"), Some(WireJson::String(found)) if found == "media")
                    {
                        return (binary.header, binary.payload);
                    }
                }
                Some(PipeFrame::Message(_)) => {}
                None => panic!("helper pipe closed before media"),
            }
        }
    }
}

fn in_process_spawner(helper_slot: Rc<RefCell<Option<FakeHelper>>>) -> HelperSpawner {
    Rc::new(move || {
        let slot = Rc::clone(&helper_slot);
        Box::pin(async move {
            let (broker_side, helper_side) = tokio::io::duplex(256 * 1024);
            *slot.borrow_mut() = Some(FakeHelper {
                pipe: helper_side,
                decoder: FrameDecoder::new(),
            });
            Ok(HelperConnection {
                pipe: Box::new(broker_side),
                process: Box::new(FakeProcess::new()),
            })
        })
    })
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

type EncodedRequest = (TabId, EncodedCodec, EncodedProfile, Option<i64>);
type StreamControl = (TabId, Option<i64>, Option<i64>, bool);

struct TailnetDriver {
    encodes: Cell<bool>,
    encoded_requests: RefCell<Vec<EncodedRequest>>,
    stream_controls: RefCell<Vec<StreamControl>>,
    stream_events: Rc<RefCell<Vec<(String, TabId)>>>,
    inputs: RefCell<Vec<String>>,
    window_sizes: RefCell<Vec<(TabId, Option<WindowSize>)>>,
    room: RefCell<Option<WindowRoom>>,
}

impl TailnetDriver {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            encodes: Cell::new(true),
            encoded_requests: RefCell::new(Vec::new()),
            stream_controls: RefCell::new(Vec::new()),
            stream_events: Rc::new(RefCell::new(Vec::new())),
            inputs: RefCell::new(Vec::new()),
            window_sizes: RefCell::new(Vec::new()),
            room: RefCell::new(None),
        })
    }
}

impl HandoffDriver for TailnetDriver {
    fn open_frame_stream(
        &self,
        tab_id: TabId,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        let events = Rc::clone(&self.stream_events);
        Box::pin(async move {
            events.borrow_mut().push(("start".to_owned(), tab_id));
            let (tx, rx) = mpsc::unbounded_channel();
            let _ = tx.send(StreamItem::Frame(Frame {
                width: 320,
                height: 200,
                jpeg: Bytes::from_static(b"\xff\xd8TAILNET\xff\xd9"),
            }));
            let stop_events = Rc::clone(&events);
            Ok(Box::new(FakeStream {
                rx,
                on_close: Some(Box::new(move || {
                    stop_events.borrow_mut().push(("stop".to_owned(), tab_id));
                })),
            }) as Box<dyn StreamHandle>)
        })
    }

    fn open_encoded_stream(
        &self,
        tab_id: TabId,
        codec: EncodedCodec,
        _stills: bool,
        profile: EncodedProfile,
        bitrate: Option<i64>,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        let events = Rc::clone(&self.stream_events);
        Box::pin(async move {
            if !self.encodes.get() {
                return Err(EngineError::Adapter(AdapterError::UnsupportedCodec));
            }
            self.encoded_requests
                .borrow_mut()
                .push((tab_id, codec, profile, bitrate));
            events
                .borrow_mut()
                .push(("encoded-start".to_owned(), tab_id));
            let (tx, rx) = mpsc::unbounded_channel();
            let _ = tx.send(StreamItem::Encoded(EncodedMessage {
                header: EncodedHeader::Frame(EncodedUnit {
                    stream: 1,
                    codec: EncodedCodec::H264,
                    composite: 1,
                    timestamp_us: 1000,
                    key: true,
                    width: 640,
                    height: 480,
                    profile: "42e01f".to_owned(),
                    source: Rectangle {
                        x: 0,
                        y: 0,
                        width: 640,
                        height: 480,
                    },
                    device_pixel_ratio: FiniteF64::new(1.0).expect("dpr"),
                }),
                payload: Bytes::from_static(b"\x00\x00\x00\x01\x67unit"),
            }));
            let stop_events = Rc::clone(&events);
            Ok(Box::new(FakeStream {
                rx,
                on_close: Some(Box::new(move || {
                    stop_events
                        .borrow_mut()
                        .push(("encoded-stop".to_owned(), tab_id));
                })),
            }) as Box<dyn StreamHandle>)
        })
    }

    fn stream_control(
        &self,
        tab_id: TabId,
        bitrate: Option<i64>,
        max_fps: Option<i64>,
        keyframe: bool,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.stream_controls
                .borrow_mut()
                .push((tab_id, bitrate, max_fps, keyframe));
            Ok(())
        })
    }

    fn forward_input(
        &self,
        _tab_id: TabId,
        input: ForwardedInput,
    ) -> BoxFuture<'_, Result<bool, EngineError>> {
        Box::pin(async move {
            self.inputs.borrow_mut().push(input.kind().to_owned());
            Ok(true)
        })
    }

    fn focused_field(&self, _tab_id: TabId) -> BoxFuture<'_, Result<FocusedField, EngineError>> {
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
        Box::pin(async move { Ok(*self.room.borrow()) })
    }

    fn size_window(
        &self,
        tab_id: TabId,
        size: Option<WindowSize>,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.window_sizes.borrow_mut().push((tab_id, size));
            Ok(())
        })
    }
}

fn hex_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert_eq!(0, bytes.len() % 2);
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let pair = std::str::from_utf8(bytes.get(index..index + 2).expect("pair")).expect("utf8");
        out.push(u8::from_str_radix(pair, 16).expect("hex"));
        index += 2;
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn protocol_to_wire(value: &Wire) -> WireJson {
    match value {
        Wire::Null => WireJson::Null,
        Wire::Bool(flag) => WireJson::Bool(*flag),
        Wire::Integer(number) => WireJson::from(number.as_i64().expect("i64")),
        Wire::Float(number) => WireJson::Number(
            betake_firefox::wire::json::Number::from_f64(number.get()).expect("finite"),
        ),
        Wire::String(text) => WireJson::String(text.to_utf8().expect("utf8")),
        Wire::Array(items) => WireJson::Array(items.iter().map(protocol_to_wire).collect()),
        Wire::Object(map) => {
            let mut object = WireObject::new();
            for (key, value) in map.iter() {
                object.set(key.to_utf8().expect("utf8"), protocol_to_wire(value));
            }
            WireJson::Object(object)
        }
    }
}

#[test]
fn broker_frames_match_helpers_golden_frames() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tailnet/frames.json");
    let raw = std::fs::read_to_string(path).expect("golden frames");
    let wrapped = format!(r#"{{"cases":{raw}}}"#);
    let mut framed = Vec::with_capacity(4 + wrapped.len());
    framed.extend_from_slice(&u32::try_from(wrapped.len()).expect("u32").to_be_bytes());
    framed.extend_from_slice(wrapped.as_bytes());
    let root = betake_protocol::decode_frame(&framed).expect("decode golden");
    let Some(Wire::Array(cases)) = root.get("cases") else {
        panic!("cases array");
    };
    assert!(!cases.is_empty());
    for case in cases {
        let Wire::Object(case) = case else {
            panic!("case object");
        };
        let wire_header = protocol_to_wire(case.get("header").expect("header"));
        let WireJson::Object(ref header) = wire_header else {
            panic!("header must be object");
        };
        let Some(Wire::String(expected_hex)) = case.get("frame_hex") else {
            panic!("frame_hex");
        };
        let expected_hex = expected_hex.to_utf8().expect("utf8");
        let binary = matches!(case.get("binary"), Some(Wire::Bool(true)));
        let encoded = if binary {
            let Some(Wire::String(payload_hex)) = case.get("payload_hex") else {
                panic!("payload_hex");
            };
            let payload = hex_decode(&payload_hex.to_utf8().expect("utf8"));
            encode_binary(header, &payload).expect("encode binary")
        } else {
            encode_message(header).expect("encode message")
        };
        assert_eq!(expected_hex, hex_encode(&encoded));
        let mut decoder = FrameDecoder::new();
        decoder.push(&encoded);
        let decoded = decoder.next_frame().expect("decode").expect("frame");
        assert!(decoder.next_frame().expect("eof").is_none());
        if binary {
            let Some(Wire::String(payload_hex)) = case.get("payload_hex") else {
                panic!("payload_hex");
            };
            let payload = hex_decode(&payload_hex.to_utf8().expect("utf8"));
            match decoded {
                PipeFrame::Binary(frame) => {
                    assert_eq!(*header, frame.header);
                    assert_eq!(payload, frame.payload);
                }
                PipeFrame::Message(_) => panic!("expected binary frame"),
            }
        } else {
            match decoded {
                PipeFrame::Message(message) => assert_eq!(*header, message),
                PipeFrame::Binary(_) => panic!("expected message frame"),
            }
        }
    }
}

#[test]
fn bitrate_caps_must_be_ordered_and_above_minimum() {
    assert!(BitrateCaps::new(0, 1, 2).is_none());
    assert!(BitrateCaps::new(MIN_ENCODED_BITRATE - 1, 200_000, 300_000).is_none());
    assert!(BitrateCaps::new(300_000, 200_000, 400_000).is_none());
    assert!(BitrateCaps::new(150_000, 500_000, 400_000).is_none());
    let valid = BitrateCaps::new(150_000, 2_500_000, 8_000_000).expect("valid");
    assert_eq!(2_500_000, valid.initial());
}

#[test]
fn check_state_directory_enforces_owner_only_permissions() {
    let root = std::env::temp_dir().join(format!("betake-tailnet-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let parent = root.join("parent");
    let state = parent.join("state");
    std::fs::create_dir_all(&state).expect("create");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod root");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .expect("chmod parent");
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).expect("chmod state");

    assert!(check_state_directory(&state, None).is_ok());

    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o750)).expect("chmod 750");
    assert!(check_state_directory(&state, None).is_err());

    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).expect("chmod 700");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o770))
        .expect("chmod parent 770");
    assert!(check_state_directory(&state, None).is_err());

    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .expect("chmod parent 700");
    let file = parent.join("file");
    std::fs::write(&file, b"x").expect("write");
    assert!(check_state_directory(&file, None).is_err());
    assert!(check_state_directory(&parent.join("missing"), None).is_err());

    let link = parent.join("link");
    std::os::unix::fs::symlink(&state, &link).expect("symlink");
    assert!(check_state_directory(&link, None).is_ok());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn node_report_parses_prioritizes_reasons_and_warns_fourteen_days_ahead() {
    let now = Wall::from_micros(1_794_657_600_000_000);
    let parsed = NodeReport::parse(
        &WireObject::new()
            .with("type", "node")
            .with("state", "running")
            .with("tagged", false)
            .with("key_expiry", "2026-11-28T12:00:00Z"),
    )
    .expect("parsed");
    assert_eq!(NodeState::Running, parsed.state);
    assert!(!parsed.tagged);
    assert!(parsed.key_expiry.is_some());

    assert!(NodeReport::parse(&WireObject::new().with("state", "bogus")).is_none());

    assert_eq!(
        Some(STATE_UNSAFE),
        NodeReport::new(NodeState::UnsafeState, true, None).unavailable(now)
    );
    assert_eq!(
        Some(NODE_TAGGED),
        NodeReport::new(NodeState::NeedsLogin, true, None).unavailable(now)
    );
    assert_eq!(
        Some(NODE_NEEDS_LOGIN),
        NodeReport::new(NodeState::NeedsLogin, false, None).unavailable(now)
    );
    assert_eq!(
        Some(NODE_NEEDS_SETUP),
        NodeReport::new(NodeState::NeedsSetup, false, None).unavailable(now)
    );
    assert_eq!(
        Some(NODE_KEY_EXPIRED),
        NodeReport::new(
            NodeState::Running,
            false,
            Some(Wall::from_micros(now.as_micros() - 1))
        )
        .unavailable(now)
    );
    assert_eq!(
        Some(NODE_OFFLINE),
        NodeReport::new(NodeState::Starting, false, None).unavailable(now)
    );

    let day_us = 86_400_i64 * 1_000_000;
    let fifteen_days = NodeReport::new(
        NodeState::Running,
        false,
        Some(Wall::from_micros(now.as_micros() + 15 * day_us)),
    );
    assert!(fifteen_days.warning(now).is_none());

    let ten_days = NodeReport::new(
        NodeState::Running,
        false,
        Some(Wall::from_micros(now.as_micros() + 10 * day_us)),
    );
    let warning = ten_days.warning(now).expect("warning");
    assert!(warning.contains("in 10 days"), "{warning}");

    assert_eq!(Some(NODE_NOT_SET_UP), TailnetNotSetUp.refusal());
    let not_set_up = TailnetNotSetUp.status();
    assert_eq!(
        Some(&Wire::String(JsonString::from("tailnet"))),
        not_set_up.get("mode")
    );
    assert_eq!(
        Some(&Wire::String(JsonString::from("not_set_up"))),
        not_set_up.get("node")
    );
}

#[test]
fn tailnet_view_supervises_helper_bridges_streams_and_handles_no_h264_fallback() {
    run_local(async {
        let clock = Clock::system();
        let driver = TailnetDriver::new();
        *driver.room.borrow_mut() = Some(WindowRoom {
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
        let helper_slot = Rc::new(RefCell::new(None));
        let view = TailnetView::new(
            Rc::clone(&driver) as Rc<dyn HandoffDriver>,
            in_process_spawner(Rc::clone(&helper_slot)),
            BitrateCaps::PRODUCTION,
            clock.clone(),
        );
        view.start();
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");

        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "running")
                    .with("tagged", false),
            )
            .await;
        helper
            .send(&WireObject::new().with("type", "ready").with("host", HOST))
            .await;
        wait_until(|| view.serving()).await;
        assert_eq!(Some(HOST.to_owned()), view.host());
        assert_eq!(NodeState::Running, view.report().state);

        let tab = TabId::parse("tab-1").expect("tab");
        let refused = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let admit_refused = view.admit(Rc::clone(&refused));
        let reply_refused = async {
            let opening = helper.expect_message("open").await;
            assert_eq!(
                Some(&WireJson::String(refused.token().to_owned())),
                opening.get("handoff")
            );
            helper
                .send(
                    &WireObject::new()
                        .with("type", "refused")
                        .with("handoff", refused.token())
                        .with("detail", "no profile"),
                )
                .await;
        };
        let (admit_result, ()) = tokio::join!(admit_refused, reply_refused);
        assert_eq!(
            Err(ViewError::Refused("no profile".to_owned())),
            admit_result
        );
        assert!(view.serving());

        let handoff = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let expected_link = format!("https://{HOST}/h/{}/", handoff.token());
        let admit_ok = view.admit(Rc::clone(&handoff));
        let reply_ok = async {
            let opening = helper.expect_message("open").await;
            assert_eq!(
                Some(&WireJson::String("example.com".to_owned())),
                opening.get("site")
            );
            assert_eq!(
                Some(&WireJson::String("constrained-baseline".to_owned())),
                opening.get("profile")
            );
            helper
                .send(
                    &WireObject::new()
                        .with("type", "opened")
                        .with("handoff", handoff.token())
                        .with("link", expected_link.as_str()),
                )
                .await;
        };
        let (admit_result, ()) = tokio::join!(admit_ok, reply_ok);
        assert_eq!(Ok(Some(expected_link.clone())), admit_result);
        assert_eq!(ViewAccess::Link(expected_link), view.entry(&handoff).access);

        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer")
                    .with("handoff", handoff.token())
                    .with("transport", "webrtc"),
            )
            .await;
        let (media_header, media_payload) = helper.expect_media().await;
        assert_eq!(b"\x00\x00\x00\x01\x67unit", media_payload.as_slice());
        assert_eq!(
            Some(&WireJson::String(handoff.token().to_owned())),
            media_header.get("handoff")
        );

        helper
            .send(
                &WireObject::new()
                    .with("type", "keyframe")
                    .with("handoff", handoff.token()),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "bitrate")
                    .with("handoff", handoff.token())
                    .with("bitrate", 900_000_i64),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "frame_rate")
                    .with("handoff", handoff.token())
                    .with("max_fps", 15_i64),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "frame_rate")
                    .with("handoff", handoff.token())
                    .with("max_fps", 0_i64),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "report")
                    .with("handoff", handoff.token())
                    .with("message", r#"{"type":"area","width":475,"height":605}"#),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "input")
                    .with("handoff", handoff.token())
                    .with("message", r#"{"type":"text","text":"abc"}"#),
            )
            .await;
        wait_until(|| driver.stream_controls.borrow().len() == 3).await;
        wait_until(|| driver.inputs.borrow().len() == 1).await;
        wait_until(|| !driver.window_sizes.borrow().is_empty()).await;
        assert_eq!(
            vec![
                (tab, None, None, true),
                (tab, Some(900_000), None, false),
                (tab, None, Some(15), false),
            ],
            *driver.stream_controls.borrow()
        );

        driver.encodes.set(false);
        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer_gone")
                    .with("handoff", handoff.token()),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer")
                    .with("handoff", handoff.token())
                    .with("transport", "webrtc"),
            )
            .await;
        let fallback = helper.expect_message("fallback").await;
        assert_eq!(
            Some(&WireJson::String("no_h264".to_owned())),
            fallback.get("reason")
        );
        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer")
                    .with("handoff", handoff.token())
                    .with("transport", "websocket"),
            )
            .await;
        let (_jpeg_header, jpeg_payload) = helper.expect_media().await;
        assert_eq!(b"\xff\xd8TAILNET\xff\xd9", jpeg_payload.as_slice());

        let revoke = view.revoke(&handoff);
        let expect_close = helper.expect_message("close");
        let ((), close_msg) = tokio::join!(revoke, expect_close);
        assert_eq!(
            Some(&WireJson::String(handoff.token().to_owned())),
            close_msg.get("handoff")
        );
        assert_eq!(Some(&(tab, None)), driver.window_sizes.borrow().last());

        view.close().await;
        assert!(!view.serving());
    });
}

#[test]
fn tailnet_view_preserves_needs_login_after_helper_exits_and_flags_unsafe_state() {
    run_local(async {
        let clock = Clock::system();
        let driver = TailnetDriver::new();
        let helper_slot = Rc::new(RefCell::new(None));
        let view = TailnetView::new(
            Rc::clone(&driver) as Rc<dyn HandoffDriver>,
            in_process_spawner(Rc::clone(&helper_slot)),
            BitrateCaps::PRODUCTION,
            clock.clone(),
        );
        view.start();
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");
        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "needs_login")
                    .with("tagged", false),
            )
            .await;
        wait_until(|| view.report().state == NodeState::NeedsLogin).await;
        drop(helper);
        wait_until(|| !view.serving()).await;
        assert_eq!(NodeState::NeedsLogin, view.report().state);
        assert_eq!(
            Some(&Wire::String(JsonString::from(NODE_NEEDS_LOGIN))),
            view.status().get("unavailable")
        );
        view.close().await;

        let bad_dir =
            std::env::temp_dir().join(format!("betake-tailnet-unsafe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&bad_dir);
        std::fs::create_dir_all(&bad_dir).expect("create");
        std::fs::set_permissions(&bad_dir, std::fs::Permissions::from_mode(0o750)).expect("chmod");
        let unsafe_view = TailnetView::new(
            driver,
            helper_spawner(vec![OsString::from("true")], Some(bad_dir.clone())),
            BitrateCaps::PRODUCTION,
            clock,
        );
        unsafe_view.start();
        wait_until(|| unsafe_view.report().state == NodeState::UnsafeState).await;
        assert_eq!(
            Some(&Wire::String(JsonString::from(STATE_UNSAFE))),
            unsafe_view.status().get("unavailable")
        );
        unsafe_view.close().await;
        let _ = std::fs::remove_dir_all(&bad_dir);
    });
}

#[test]
fn spawned_helper_reads_inherited_pipe_fd_until_broker_closes() {
    run_local(async {
        let clock = Clock::system();
        let driver = TailnetDriver::new();
        let written: String = [
            r#"{"type":"node","state":"running","tagged":false}"#.to_owned(),
            format!(r#"{{"type":"ready","host":"{HOST}"}}"#),
        ]
        .iter()
        .flat_map(|body| {
            let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
            frame.push(1);
            frame.extend_from_slice(body.as_bytes());
            frame
        })
        .map(|byte| format!("\\{byte:03o}"))
        .collect();
        let script = format!(
            "while [ \"$1\" != -pipe-fd ]; do shift; done; eval \"exec 3<&$2\"; \
             printf '{written}' >&3; exec cat <&3 >/dev/null"
        );
        let command = vec![
            OsString::from("sh"),
            OsString::from("-c"),
            OsString::from(script),
            OsString::from("sh"),
            OsString::from("serve"),
        ];
        let view = TailnetView::new(
            driver,
            helper_spawner(command, None),
            BitrateCaps::PRODUCTION,
            clock,
        );
        view.start();
        wait_until(|| view.serving()).await;
        assert_eq!(Some(HOST.to_owned()), view.host());
        assert_eq!(NodeState::Running, view.report().state);
        view.close().await;
        assert!(!view.serving());
    });
}

#[test]
fn tailnet_broker_view_status_reflects_live_node_state() {
    let directory =
        std::env::temp_dir().join(format!("betake-tailnet-broker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("scratch");
    std::fs::write(
        directory.join("script-1.json"),
        json!({"replies": [
            {"operation": "create_tab", "result": {"tab_id": "tab-1", "url": SIGN_IN_URL, "title": "Sign in"}}
        ]})
        .to_string(),
    )
    .expect("script");
    let clock = Clock::controllable();
    let recorder = Recorder::open(
        &directory.join("journal"),
        random_uuid().expect("uuid"),
        clock.wall(),
    )
    .expect("journal");
    let helper_slot = Rc::new(RefCell::new(None));
    let launcher = Launcher {
        command: crate::fake_adapter::launches(&directory),
        config: None,
    };
    let setup = BrowserSetup {
        stores: crate::broker::ArtifactStores::default(),
        launcher: Some(launcher),
        security: Security::new(&directory, None),
        policy: SupervisionPolicy::default(),
        start_browser: false,
        classifier: Rc::new(betake_classifier::PageClassifier::load().expect("classifier")),
        account_sites: Vec::new(),
        handoff_view: HandoffViewSetup::Tailnet {
            spawner: in_process_spawner(Rc::clone(&helper_slot)),
            caps: BitrateCaps::PRODUCTION,
        },
        machine_setup: None,
        search_engines: Vec::new(),
        harness_control: false,
        lab: crate::lab::LabSettings::signed_in_only(),
        vault: crate::credentials::VaultSettings::absent(),
    };
    let broker = Rc::new(Broker::new(clock, recorder, Vec::new(), setup));
    run_local(async {
        broker.start_housekeeping();
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");
        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "running")
                    .with("tagged", false),
            )
            .await;
        helper
            .send(&WireObject::new().with("type", "ready").with("host", HOST))
            .await;
        wait_until(|| {
            matches!(
                broker.handoffs.view_status().get("host"),
                Some(Wire::String(value)) if value.to_utf8().as_deref() == Some(HOST)
            )
        })
        .await;

        let agent = SessionId::for_session(Some(&SessionValue::new("agent").expect("session")));
        let slot = broker.request_slot().await.expect("slot");
        let id = RequestId::new(&JsonString::from("vs-1")).expect("id");
        let Submitted { mut progress, .. } = broker
            .submit(
                agent,
                &id,
                Admitted::Ready {
                    operation: Operation::ViewStatus,
                    command: Command::ViewStatus,
                    queue_deadline: betake_core::Deadline::new(broker.clock.monotonic(), 60_000),
                    execution_timeout_ms: Some(15_000),
                },
                ClientUsage::default(),
                None,
                slot,
            )
            .expect("submit");
        let recorded: Rc<Recorded> = progress
            .wait_for(|progress| progress.terminal().is_some())
            .await
            .expect("terminal")
            .terminal()
            .cloned()
            .expect("terminal");
        let Outcome::Succeeded(result) = &recorded.terminal.outcome else {
            panic!("expected succeeded view.status");
        };
        assert_eq!(
            Some(&Wire::String(JsonString::from("tailnet"))),
            result.get("mode")
        );
        assert_eq!(
            Some(&Wire::String(JsonString::from("running"))),
            result.get("node")
        );
        assert_eq!(
            Some(&Wire::String(JsonString::from(HOST))),
            result.get("host")
        );
        assert!(result.get("unavailable").is_none());
        let report = match result.get("report") {
            Some(Wire::String(text)) => text.to_utf8().expect("utf8"),
            other => panic!("expected report, got {other:?}"),
        };
        assert!(report.contains(&format!("host: {HOST}")), "{report}");
        assert!(report.contains("tagged: no"), "{report}");

        let controls = broker.clock.controls().expect("controls");
        controls
            .answer(ClockCommand::Read {
                until_wait_us: None,
            })
            .await;
        let _ = SpawnError::Io(std::io::Error::other("unused"));
        broker.stop().await;
    });
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn revoke_and_close_do_not_hang_while_stream_open_and_forward_input_are_pending() {
    struct StuckDriver {
        open_entered: Rc<Cell<usize>>,
        input_entered: Rc<Cell<usize>>,
    }

    impl HandoffDriver for StuckDriver {
        fn open_frame_stream(
            &self,
            _tab_id: TabId,
        ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
            let open_entered = Rc::clone(&self.open_entered);
            Box::pin(async move {
                open_entered.set(open_entered.get() + 1);
                std::future::pending().await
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
            let open_entered = Rc::clone(&self.open_entered);
            Box::pin(async move {
                open_entered.set(open_entered.get() + 1);
                std::future::pending().await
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
            _tab_id: TabId,
            _input: ForwardedInput,
        ) -> BoxFuture<'_, Result<bool, EngineError>> {
            let input_entered = Rc::clone(&self.input_entered);
            Box::pin(async move {
                input_entered.set(input_entered.get() + 1);
                std::future::pending().await
            })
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
        let clock = Clock::controllable();
        let open_entered = Rc::new(Cell::new(0));
        let input_entered = Rc::new(Cell::new(0));
        let driver = Rc::new(StuckDriver {
            open_entered: Rc::clone(&open_entered),
            input_entered: Rc::clone(&input_entered),
        });
        let helper_slot = Rc::new(RefCell::new(None));
        let view = TailnetView::new(
            driver as Rc<dyn HandoffDriver>,
            in_process_spawner(Rc::clone(&helper_slot)),
            BitrateCaps::PRODUCTION,
            clock.clone(),
        );
        view.start();
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");
        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "running")
                    .with("tagged", false),
            )
            .await;
        helper
            .send(&WireObject::new().with("type", "ready").with("host", HOST))
            .await;
        wait_until(|| view.serving()).await;

        let tab = TabId::parse("tab-1").expect("tab");
        let first = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let first_link = format!("https://{HOST}/h/{}/", first.token());
        let (admitted, ()) = tokio::join!(view.admit(Rc::clone(&first)), async {
            let _ = helper.expect_message("open").await;
            helper
                .send(
                    &WireObject::new()
                        .with("type", "opened")
                        .with("handoff", first.token())
                        .with("link", first_link.as_str()),
                )
                .await;
        });
        assert_eq!(Ok(Some(first_link)), admitted);

        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer")
                    .with("handoff", first.token())
                    .with("transport", "webrtc"),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "input")
                    .with("handoff", first.token())
                    .with("message", r#"{"type":"text","text":"stuck"}"#),
            )
            .await;
        wait_until(|| open_entered.get() == 1 && input_entered.get() == 1).await;

        let controls = clock.controls().expect("controls");
        let ((), ()) = tokio::join!(view.revoke(&first), async {
            controls
                .answer(ClockCommand::Advance {
                    us: betake_protocol::ClockStep::new(4_000_000).expect("step"),
                })
                .await;
        });

        let second = ActiveHandoff::for_test(tab, "example.com", "Sign in again", &clock);
        let second_link = format!("https://{HOST}/h/{}/", second.token());
        let (admitted, ()) = tokio::join!(view.admit(Rc::clone(&second)), async {
            let _ = helper.expect_message("open").await;
            helper
                .send(
                    &WireObject::new()
                        .with("type", "opened")
                        .with("handoff", second.token())
                        .with("link", second_link.as_str()),
                )
                .await;
        });
        assert_eq!(Ok(Some(second_link)), admitted);
        helper
            .send(
                &WireObject::new()
                    .with("type", "viewer")
                    .with("handoff", second.token())
                    .with("transport", "webrtc"),
            )
            .await;
        helper
            .send(
                &WireObject::new()
                    .with("type", "input")
                    .with("handoff", second.token())
                    .with("message", r#"{"type":"text","text":"stuck2"}"#),
            )
            .await;
        wait_until(|| open_entered.get() == 2 && input_entered.get() == 2).await;

        let third = ActiveHandoff::for_test(tab, "example.com", "Interrupted open", &clock);
        let (third_result, ()) = tokio::join!(view.admit(Rc::clone(&third)), async {
            let _ = helper.expect_message("open").await;
            view.close().await;
        });
        assert_eq!(Ok(None), third_result);
        assert!(!view.serving());
    });
}

#[test]
fn helper_disconnect_during_stuck_forward_input_clears_forwarding_for_take_back() {
    struct StuckInputDriver {
        input_entered: Rc<Cell<usize>>,
    }

    impl HandoffDriver for StuckInputDriver {
        fn open_frame_stream(
            &self,
            _tab_id: TabId,
        ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
            Box::pin(async { Err(EngineError::Lost) })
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
            let input_entered = Rc::clone(&self.input_entered);
            Box::pin(async move {
                input_entered.set(input_entered.get() + 1);
                std::future::pending().await
            })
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
        let clock = Clock::controllable();
        let input_entered = Rc::new(Cell::new(0));
        let driver = Rc::new(StuckInputDriver {
            input_entered: Rc::clone(&input_entered),
        });
        let helper_slot = Rc::new(RefCell::new(None));
        let view = TailnetView::new(
            driver as Rc<dyn HandoffDriver>,
            in_process_spawner(Rc::clone(&helper_slot)),
            BitrateCaps::PRODUCTION,
            clock.clone(),
        );
        view.start();
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");
        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "running")
                    .with("tagged", false),
            )
            .await;
        helper
            .send(&WireObject::new().with("type", "ready").with("host", HOST))
            .await;
        wait_until(|| view.serving()).await;

        let tab = TabId::parse("tab-1").expect("tab");
        let handoff = ActiveHandoff::for_test(tab, "example.com", "Sign in", &clock);
        let link = format!("https://{HOST}/h/{}/", handoff.token());
        let (admitted, ()) = tokio::join!(view.admit(Rc::clone(&handoff)), async {
            let _ = helper.expect_message("open").await;
            helper
                .send(
                    &WireObject::new()
                        .with("type", "opened")
                        .with("handoff", handoff.token())
                        .with("link", link.as_str()),
                )
                .await;
        });
        assert_eq!(Ok(Some(link)), admitted);

        helper
            .send(
                &WireObject::new()
                    .with("type", "input")
                    .with("handoff", handoff.token())
                    .with("message", r#"{"type":"text","text":"stuck"}"#),
            )
            .await;
        wait_until(|| input_entered.get() == 1).await;

        let controls = clock.controls().expect("controls");
        controls
            .answer(ClockCommand::Advance {
                us: betake_protocol::ClockStep::new(60_000_000).expect("step"),
            })
            .await;
        assert!(matches!(
            handoff.take_back_now(clock.monotonic()),
            Err(betake_core::handoff_machine::TakeBackRefusal::PersonActive { .. })
        ));

        drop(helper);
        wait_until(|| !view.serving()).await;

        assert!(matches!(
            handoff.take_back_now(clock.monotonic()),
            Err(betake_core::handoff_machine::TakeBackRefusal::PersonActive { .. })
        ));
        controls
            .answer(ClockCommand::Advance {
                us: betake_protocol::ClockStep::new(5_000_000).expect("step"),
            })
            .await;
        assert!(handoff.take_back_now(clock.monotonic()).is_ok());

        view.close().await;
    });
}

async fn answered(broker: &Rc<Broker>, id: &str, operation: Operation, command: Command) -> Wire {
    let slot = broker.request_slot().await.expect("slot");
    let agent = SessionId::for_session(Some(&SessionValue::new("agent").expect("session")));
    let id = RequestId::new(&JsonString::from(id)).expect("id");
    let Submitted { mut progress, .. } = broker
        .submit(
            agent,
            &id,
            Admitted::Ready {
                operation,
                command,
                queue_deadline: betake_core::Deadline::new(broker.clock.monotonic(), 60_000),
                execution_timeout_ms: Some(15_000),
            },
            ClientUsage::default(),
            None,
            slot,
        )
        .expect("submit");
    let recorded: Rc<Recorded> = progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .expect("terminal")
        .terminal()
        .cloned()
        .expect("terminal");
    match &recorded.terminal.outcome {
        Outcome::Succeeded(result) => Wire::Object(result.clone()),
        Outcome::Failed(error) => Wire::String(error.detail.text().clone()),
    }
}

fn field(answer: &Wire, key: &str) -> Option<String> {
    let Wire::Object(object) = answer else {
        panic!("expected a result, got {answer:?}");
    };
    match object.get(key) {
        Some(Wire::String(value)) => value.to_utf8(),
        _ => None,
    }
}

#[test]
fn a_broker_started_before_setup_serves_the_view_once_setup_finishes() {
    let directory =
        std::env::temp_dir().join(format!("betake-tailnet-awaiting-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let state_dir = directory.join("tailnet");
    std::fs::create_dir_all(&state_dir).expect("scratch");
    std::fs::write(
        directory.join("script-1.json"),
        json!({"replies": [
            {"operation": "start", "result": null},
            {"operation": "create_tab", "result": {"tab_id": "tab-1", "url": SIGN_IN_URL, "title": "Sign in"}},
            {"operation": "get_url", "result": SIGN_IN_URL},
            {"operation": "stop", "result": null}
        ]})
        .to_string(),
    )
    .expect("script");
    let clock = Clock::controllable();
    let recorder = Recorder::open(
        &directory.join("journal"),
        random_uuid().expect("uuid"),
        clock.wall(),
    )
    .expect("journal");
    let helper_slot = Rc::new(RefCell::new(None));
    let setup = BrowserSetup {
        stores: crate::broker::ArtifactStores::default(),
        launcher: Some(Launcher {
            command: crate::fake_adapter::launches(&directory),
            config: None,
        }),
        security: Security::new(&directory, None),
        policy: SupervisionPolicy::default(),
        start_browser: false,
        classifier: Rc::new(betake_classifier::PageClassifier::load().expect("classifier")),
        account_sites: Vec::new(),
        handoff_view: HandoffViewSetup::TailnetAwaitingSetup {
            spawner: in_process_spawner(Rc::clone(&helper_slot)),
            caps: BitrateCaps::PRODUCTION,
            state_dir: state_dir.clone(),
        },
        machine_setup: None,
        search_engines: Vec::new(),
        harness_control: false,
        lab: crate::lab::LabSettings::signed_in_only(),
        vault: crate::credentials::VaultSettings::absent(),
    };
    let broker = Rc::new(Broker::new(clock, recorder, Vec::new(), setup));
    run_local(async {
        broker.start_housekeeping();
        let controls = Rc::clone(broker.clock.controls().expect("controls"));
        let poll = SETUP_POLL.as_micros();
        let advance = || async {
            controls
                .answer(ClockCommand::Advance {
                    us: betake_protocol::ClockStep::new(poll).expect("step"),
                })
                .await;
        };

        let before = answered(&broker, "vs-1", Operation::ViewStatus, Command::ViewStatus).await;
        assert_eq!(Some("not_set_up".to_owned()), field(&before, "node"));

        let setup_lock =
            std::fs::File::create(state_dir.join(TAILNET_LOCK_FILE)).expect("lock file");
        setup_lock.lock().expect("setup holds the node");
        std::fs::write(state_dir.join(TAILNET_STATE_FILE), "{}").expect("state");
        advance().await;
        let during = answered(&broker, "vs-2", Operation::ViewStatus, Command::ViewStatus).await;
        assert_eq!(Some("not_set_up".to_owned()), field(&during, "node"));
        assert!(helper_slot.borrow().is_none());

        drop(setup_lock);
        advance().await;
        wait_until(|| helper_slot.borrow().is_some()).await;
        let mut helper = helper_slot.borrow_mut().take().expect("helper");
        helper
            .send(
                &WireObject::new()
                    .with("type", "node")
                    .with("state", "running")
                    .with("tagged", false),
            )
            .await;
        helper
            .send(&WireObject::new().with("type", "ready").with("host", HOST))
            .await;
        wait_until(|| {
            matches!(
                broker.handoffs.view_status().get("host"),
                Some(Wire::String(value)) if value.to_utf8().as_deref() == Some(HOST)
            )
        })
        .await;

        let after = answered(&broker, "vs-3", Operation::ViewStatus, Command::ViewStatus).await;
        assert_eq!(Some("running".to_owned()), field(&after, "node"));
        assert_eq!(Some(HOST.to_owned()), field(&after, "host"));
        assert_eq!(None, field(&after, "unavailable"));

        answered(
            &broker,
            "t-1",
            Operation::TabNew,
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        let (started, ()) = tokio::join!(
            answered(
                &broker,
                "h-1",
                Operation::TabHandoff,
                Command::TabHandoff {
                    tab: None,
                    reason: JsonString::from("Sign in with your password"),
                    timeout_ms: betake_protocol::Integer::from(60_000_i64),
                },
            ),
            async {
                let open = helper.expect_message("open").await;
                let Some(WireJson::String(token)) = open.get("handoff") else {
                    panic!("open names no handoff: {open:?}");
                };
                let link = format!("https://{HOST}/h/{token}/");
                helper
                    .send(
                        &WireObject::new()
                            .with("type", "opened")
                            .with("handoff", token.as_str())
                            .with("link", link.as_str()),
                    )
                    .await;
            }
        );
        let link = field(&started, "link").expect("a tailnet link");
        assert!(link.starts_with(&format!("https://{HOST}/h/")), "{link}");

        broker.stop().await;
    });
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn setup_is_finished_once_the_node_has_state_and_setup_no_longer_holds_it() {
    let directory =
        std::env::temp_dir().join(format!("betake-tailnet-finished-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("scratch");
    assert!(!is_setup_finished(&directory));
    std::fs::write(directory.join(TAILNET_STATE_FILE), "{}").expect("state");
    assert!(is_setup_finished(&directory));
    let setup_lock = std::fs::File::create(directory.join(TAILNET_LOCK_FILE)).expect("lock file");
    setup_lock.lock().expect("setup holds the node");
    assert!(!is_setup_finished(&directory));
    drop(setup_lock);
    assert!(is_setup_finished(&directory));
    std::fs::remove_file(directory.join(TAILNET_LOCK_FILE)).expect("remove lock");
    std::fs::create_dir(directory.join(TAILNET_LOCK_FILE)).expect("lock directory");
    assert!(!is_setup_finished(&directory));
    let _ = std::fs::remove_dir_all(&directory);
}
