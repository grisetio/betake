#![cfg(test)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use betake_adapter_protocol::types::CoverControl;
use betake_firefox::wire::command::{
    AbckCookie, Codec, Command, Crop, CropChange, DataWatch, Direction, FrameSource, FrameTarget,
    InputRun, Method, Point, Profile, Rect, Request, Size, StreamChange, StreamStart, StreamTuning,
};
use betake_firefox::wire::error::{
    ErrorClass, ExtensionError, Outcome, channel_lost, navigation_reason,
};
use betake_firefox::wire::event::{Event, EventName};
use betake_firefox::wire::frame::{
    Frame, FrameDecoder, MAX_FRAME_BYTES, decode_body, encode_binary, encode_message,
};
use betake_firefox::wire::handshake::{PROTOCOL_NAME, SUPPORTED_VERSIONS, greet};
use betake_firefox::wire::ids::{
    DialogHandle, DownloadHandle, ElementMarker, FrameId, JarId, RequestId, StopToken, StreamId,
    TabHandle,
};
use betake_firefox::wire::incoming::Incoming;
use betake_firefox::wire::json::{Finite, INTEGER_DIGIT_LIMIT, Json, Number, Object};
use betake_firefox::wire::stream::{EncodedKind, StreamFrame, classify};
use serde_json::{Value, json};

const FRAME: u64 = 4_294_967_301;
const DEADLINE: f64 = 1_795_000_000_123.25;
const REQUEST_TIMEOUT_MS: u64 = 30_000;

fn vectors(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/firefox/wire")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn cases<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
    let cases = vectors[section].as_array().unwrap();
    assert!(!cases.is_empty(), "{section} has no cases");
    cases
}

fn bytes(hex: &Value) -> Vec<u8> {
    hex.as_str()
        .unwrap()
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn ours(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(*flag),
        Value::Number(number) => Json::Number(match (number.as_i64(), number.as_u64()) {
            (Some(integer), _) => integer.into(),
            (None, Some(integer)) => integer.into(),
            (None, None) => Number::from_f64(number.as_f64().unwrap()).unwrap(),
        }),
        Value::String(text) => Json::String(text.clone()),
        Value::Array(items) => Json::Array(items.iter().map(ours).collect()),
        Value::Object(fields) => Json::Object(object(fields)),
    }
}

fn object(fields: &serde_json::Map<String, Value>) -> Object {
    fields.iter().fold(Object::new(), |object, (key, value)| {
        object.with(key, ours(value))
    })
}

fn object_of(value: &Value) -> Object {
    object(value.as_object().unwrap())
}

fn same_number(ours: &Number, python: &serde_json::Number) -> bool {
    if let Some(integer) = python.as_i64() {
        return ours.as_i64() == Some(integer);
    }
    if let Some(integer) = python.as_u64() {
        return ours.as_u64() == Some(integer);
    }
    let python = python.as_f64().unwrap();
    if ours.is_integer() {
        return ours.as_i64().is_none() && ours.as_f64() == Some(python);
    }
    ours.as_f64().map(f64::to_bits) == Some(python.to_bits())
}

fn same(ours: &Json, python: &Value) -> bool {
    match (ours, python) {
        (Json::Null, Value::Null) => true,
        (Json::Bool(ours), Value::Bool(python)) => ours == python,
        (Json::Number(ours), Value::Number(python)) => same_number(ours, python),
        (Json::String(ours), Value::String(python)) => ours == python,
        (Json::Array(ours), Value::Array(python)) => {
            ours.len() == python.len()
                && ours
                    .iter()
                    .zip(python)
                    .all(|(ours, python)| same(ours, python))
        }
        (Json::Object(ours), Value::Object(python)) => same_object(ours, python),
        _ => false,
    }
}

fn same_object(ours: &Object, python: &serde_json::Map<String, Value>) -> bool {
    ours.len() == python.len()
        && ours
            .iter()
            .all(|(key, value)| python.get(key).is_some_and(|python| same(value, python)))
}

fn assert_same(ours: &Object, python: &Value, name: &Value) {
    assert!(
        same_object(ours, python.as_object().unwrap()),
        "{name}: {ours:?} is not {python}"
    );
}

fn assert_frame(frame: &Frame, expected: &Value, name: &Value) {
    match frame {
        Frame::Message(message) => assert_same(message, &expected["message"], name),
        Frame::Binary(binary) => {
            assert_same(&binary.header, &expected["header"], name);
            assert_eq!(bytes(&expected["payload_hex"]), binary.payload, "{name}");
        }
    }
}

fn only_frame(framed: &[u8]) -> Frame {
    let mut decoder = FrameDecoder::new();
    decoder.push(framed);
    let frame = decoder.next_frame().unwrap().unwrap();
    assert_eq!(0, decoder.buffered_bytes());
    frame
}

fn nested(depth: usize) -> Vec<u8> {
    [
        b"{\"a\":".as_slice(),
        &b"[".repeat(depth),
        &b"]".repeat(depth),
        b"}",
    ]
    .concat()
}

#[test]
fn the_limits_match_python() {
    let frames = vectors("frames.json");
    let handshake = vectors("handshake.json");

    assert_eq!(json!(MAX_FRAME_BYTES), frames["frame_limit_bytes"]);
    assert_eq!(json!(INTEGER_DIGIT_LIMIT), frames["integer_digit_limit"]);
    assert_eq!(json!(PROTOCOL_NAME), handshake["protocol"]);
    assert_eq!(json!(SUPPORTED_VERSIONS), handshake["versions"]);
}

#[test]
fn frames_encode_to_what_python_reads_and_read_what_python_encodes() {
    let frames = vectors("frames.json");
    for case in cases(&frames, "encode") {
        let name = &case["name"];
        let encoded = if case["kind"] == "message" {
            encode_message(&object_of(&case["message"]))
        } else {
            encode_binary(&object_of(&case["header"]), &bytes(&case["payload_hex"]))
        }
        .unwrap();
        let python = bytes(&case["frame_hex"]);

        assert_eq!(python.get(4), encoded.get(4), "{name}");
        assert_frame(&only_frame(&encoded), case, name);
        assert_frame(&only_frame(&python), case, name);
    }
}

#[test]
fn bodies_decode_or_are_refused_as_the_vectors_say() {
    let frames = vectors("frames.json");
    for case in cases(&frames, "decode") {
        let name = &case["name"];
        let kind = u8::try_from(case["kind"].as_u64().unwrap()).unwrap();
        match decode_body(kind, &bytes(&case["body_hex"])) {
            Ok(frame) => {
                assert!(case.get("refused").is_none(), "{name} was read: {frame:?}");
                assert_frame(&frame, case, name);
            }
            Err(refused) => assert_eq!(json!(refused.to_string()), case["refused"], "{name}"),
        }
    }
}

#[test]
fn integers_are_read_up_to_python_s_digit_limit() {
    let frames = vectors("frames.json");
    for case in cases(&frames, "integer_digits") {
        let digits = usize::try_from(case["digits"].as_u64().unwrap()).unwrap();
        for sign in ["", "-"] {
            let text = format!("{sign}{}", "9".repeat(digits));
            let decoded = decode_body(1, format!("{{\"a\":{text}}}").as_bytes());

            match decoded {
                Ok(Frame::Message(message)) => {
                    assert!(case.get("refused").is_none(), "{digits} digits were read");
                    let number = message.get("a").and_then(Json::as_number).unwrap();
                    assert_eq!(text, number.to_string());
                    assert!(number.is_integer());
                    assert_eq!(sign.is_empty(), number.is_positive());
                }
                Ok(Frame::Binary(_)) => panic!("a message decoded to a binary frame"),
                Err(refused) => assert_eq!(json!(refused.to_string()), case["refused"]),
            }
        }
    }
}

#[test]
fn nesting_has_no_limit_where_python_s_recursion_ends() {
    let frames = vectors("frames.json");
    let depths: Vec<usize> = cases(&frames, "nesting")
        .iter()
        .map(|case| {
            assert_eq!("accepted", case["outcome"]);
            usize::try_from(case["depth"].as_u64().unwrap()).unwrap()
        })
        .collect();
    assert!(
        frames["nesting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|case| case["python"] == "RecursionError")
    );

    for depth in depths {
        let body = nested(depth);
        let Frame::Message(message) = decode_body(1, &body).unwrap() else {
            panic!("a message decoded to a binary frame");
        };
        let copy = message.clone();

        assert_eq!(body, message.to_text().into_bytes());
        assert_eq!(message, copy);
        assert_eq!(body.len() + 5, encode_message(&copy).unwrap().len());
        drop(message);
        drop(copy);
    }
}

#[test]
fn split_streams_yield_python_s_frames_and_end_as_python_s_reader_does() {
    let frames = vectors("frames.json");
    for case in cases(&frames, "streams") {
        let name = &case["name"];
        let mut decoder = FrameDecoder::new();
        let mut read = Vec::new();
        let mut feeds = Vec::new();
        let mut end = json!("closed");
        for chunk in case["chunks_hex"].as_array().unwrap() {
            decoder.push(&bytes(chunk));
            let before = read.len();
            loop {
                match decoder.next_frame() {
                    Ok(Some(frame)) => read.push(frame),
                    Ok(None) => break,
                    Err(refused) => {
                        end = json!({"refused": refused.to_string()});
                        assert_eq!(Err(refused), decoder.next_frame(), "{name}");
                        break;
                    }
                }
            }
            feeds.push(read.len() - before);
        }
        let expected = case["frames"].as_array().unwrap();

        assert_eq!(case["end"], end, "{name}");
        assert_eq!(expected.len(), read.len(), "{name}");
        for (frame, expected) in read.iter().zip(expected) {
            assert_frame(frame, expected, name);
        }
        if let Some(python) = case.get("feeds") {
            let python: Vec<usize> = python
                .as_array()
                .unwrap()
                .iter()
                .map(|fed| fed.as_array().unwrap().len())
                .collect();
            assert_eq!(python, feeds, "{name}");
        }
    }
}

#[test]
fn every_handshake_ends_and_answers_as_python_s_does() {
    let handshake = vectors("handshake.json");
    for case in cases(&handshake, "cases") {
        let name = &case["name"];
        let mut decoder = FrameDecoder::new();
        decoder.push(&bytes(&case["received_hex"]));
        let first = decoder.next_frame().ok().flatten();
        assert!(first.is_some() || case["closes"] == true || decoder.next_frame().is_err());

        let greeting = greet(first.as_ref());

        let reply = greeting
            .reply
            .map(|reply| encode_message(&reply.message()).unwrap());
        let python = (!case["reply_hex"].is_null()).then(|| bytes(&case["reply_hex"]));
        assert_eq!(python, reply, "{name}");
        match greeting.outcome {
            Ok(version) => {
                assert_eq!(json!(version.get()), case["version"], "{name}");
                assert!(case["failure"].is_null(), "{name}");
            }
            Err(failure) => assert_eq!(
                json!({
                    "kind": "launch_failed",
                    "cause": failure.launch_cause(),
                    "detail": failure.to_string(),
                }),
                case["failure"],
                "{name}"
            ),
        }
    }
}

fn tab() -> TabHandle {
    TabHandle::new("t1")
}

fn finite(value: f64) -> Finite {
    Finite::new(value).unwrap()
}

fn point(x: f64, y: f64) -> Point {
    Point {
        x: finite(x),
        y: finite(y),
    }
}

fn marker(element: &str, document: &str) -> ElementMarker {
    ElementMarker {
        element: element.to_owned(),
        document: document.to_owned(),
    }
}

fn target() -> ElementMarker {
    marker("element-3", "document-7")
}

fn parsed(text: &str) -> Object {
    Json::parse(text).unwrap().into_object().unwrap()
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn steps() -> Vec<Object> {
    vec![
        parsed(r#"{"kind":"move","at":0.0,"x":10.5,"y":20.0}"#),
        parsed(r#"{"kind":"mousedown","at":12.345,"x":10.5,"y":20.0,"button":0}"#),
        parsed(r#"{"kind":"keydown","at":80.0,"key":"a","code":"KeyA"}"#),
    ]
}

fn input_run(run: InputRun) -> Command {
    Command::InputRun {
        tab: tab(),
        steps: steps(),
        deadline: finite(DEADLINE),
        run,
    }
}

fn media() -> String {
    "https://example.test/a.png".to_owned()
}

fn stream(number: u64) -> StreamId {
    StreamId::new(number).unwrap()
}

fn control(change: StreamChange) -> Command {
    Command::StreamControl {
        stream: stream(1),
        change,
    }
}

fn data_watch() -> DataWatch {
    DataWatch::default_watch()
}

fn page_cookies() -> Command {
    Command::PageCookies {
        tab: tab(),
        patterns: texts(&[
            "_abck",
            "cf_clearance",
            "__cf_bm",
            "__cflb",
            "datadome",
            "_px*",
            "incap_ses_*",
            "visid_incap_*",
            "reese84",
            "aws-waf-token",
        ]),
        abck: AbckCookie {
            name: "_abck".to_owned(),
            markers: vec![
                ("~-1~".to_owned(), "invalid".to_owned()),
                ("~0~".to_owned(), "valid".to_owned()),
            ],
        },
    }
}

fn launch_command(name: &str) -> Option<Command> {
    Some(match name {
        "startup-report-at-launch" => Command::StartupReport,
        "webgl-renderer" => Command::WebglRenderer,
        "download-limit" => Command::DownloadLimit {
            max_bytes: betake_core::downloads::DOWNLOAD_MAX_BYTES as u64,
        },
        "data-watch" => Command::DataWatch(data_watch()),
        "ping" => Command::Ping,
        "quit" => Command::Quit,
        _ => return None,
    })
}

fn request_command(name: &str) -> Command {
    let frame = FrameId::new(FRAME);
    let top = FrameId::new(0);
    match name {
        "startup-report" => Command::StartupReport,
        "open-tab" => Command::OpenTab,
        "open-jar" => Command::OpenJar,
        "open-jar-tab" => Command::OpenJarTab { jar: JarId::new(7) },
        "close-jar" => Command::CloseJar { jar: JarId::new(7) },
        "navigate" => Command::Navigate {
            tab: tab(),
            url: "https://example.test/a?b=é&c=%20".to_owned(),
        },
        "traverse-back" => Command::Traverse {
            tab: tab(),
            direction: Direction::Back,
        },
        "traverse-forward" => Command::Traverse {
            tab: tab(),
            direction: Direction::Forward,
        },
        "reload" => Command::Reload { tab: tab() },
        "describe-tab" => Command::DescribeTab { tab: tab() },
        "close-tab" => Command::CloseTab { tab: tab() },
        "dialog-answer-prompt" => Command::DialogAnswer {
            dialog: DialogHandle::new("d1"),
            accept: true,
            text: Some("typed é".to_owned()),
        },
        "dialog-answer-accept" => Command::DialogAnswer {
            dialog: DialogHandle::new("d1"),
            accept: true,
            text: None,
        },
        "dialog-answer-dismiss" => Command::DialogAnswer {
            dialog: DialogHandle::new("d1"),
            accept: false,
            text: None,
        },
        "download-await" => Command::DownloadAwait {
            tab: tab(),
            since_ms: 0,
            wait_ms: 250,
        },
        "download-discard" => Command::DownloadDiscard {
            download: DownloadHandle::new("download-4"),
        },
        "document-shown" => Command::DocumentShown {
            tab: tab(),
            wait_ms: 15_000,
        },
        "document-described" => Command::DocumentDescribed { tab: tab() },
        "data-sockets" => Command::DataSockets { tab: tab() },
        "media-received" => Command::MediaReceived {
            tab: tab(),
            url: media(),
            wait_ms: 2_000,
        },
        "media-expect" => Command::MediaExpect {
            tab: tab(),
            url: media(),
        },
        "media-arrived" => Command::MediaArrived {
            tab: tab(),
            url: media(),
            wait_ms: 2_000,
        },
        "media-cached" => Command::MediaCached {
            tab: tab(),
            url: media(),
        },
        "media-unexpect" => Command::MediaUnexpect {
            tab: tab(),
            url: media(),
        },
        "page-cookies" => page_cookies(),
        "page-run" => Command::PageRun {
            tab: tab(),
            frame: top,
            source: "() => document.title".to_owned(),
            receiver: None,
            arg: Json::Null,
        },
        "page-run-on-an-element" => Command::PageRun {
            tab: tab(),
            frame,
            source: "(element, arg) => arg".to_owned(),
            receiver: Some(target()),
            arg: Object::new()
                .with("limit", 5_u64)
                .with("ratio", finite(0.5))
                .with("targets", vec![&target()])
                .with("on", true)
                .into(),
        },
        "page-frames" => Command::PageFrames { tab: tab() },
        "viewer-text" => Command::ViewerText {
            tab: tab(),
            wait_ms: 500,
            max_chars: 16 * 1024 * 1024,
        },
        "viewer-view" => Command::ViewerView { tab: tab() },
        "page-image" => Command::PageImage {
            tab: tab(),
            rect: Rect {
                x: finite(0.0),
                y: finite(12.5),
                width: finite(800.0),
                height: finite(600.25),
            },
            scale: finite(2.0),
        },
        "input-read" => Command::InputRead {
            tab: tab(),
            frame,
            name: "scale".to_owned(),
            args: Object::new(),
        },
        "input-read-with-arguments" => Command::InputRead {
            tab: tab(),
            frame: top,
            name: "scroller".to_owned(),
            args: Object::new()
                .with("target", &marker("element-9", "document-1"))
                .with("horizontal", false),
        },
        "input-frames" => Command::InputFrames {
            tab: tab(),
            name: "focused".to_owned(),
            args: Object::new(),
        },
        "input-segments" => Command::InputSegments {
            tab: tab(),
            frame,
            target: target(),
        },
        "input-activate" => Command::InputActivate {
            tab: tab(),
            deadline: finite(DEADLINE),
        },
        "input-pointer" => Command::InputPointer { tab: tab() },
        "input-covered" => Command::InputCovered {
            tab: tab(),
            frame,
            target: target(),
            point: point(10.5, 20.0),
        },
        "input-dropdown" => Command::InputDropdown { tab: tab() },
        "input-run" => input_run(InputRun::Agent {
            frames: BTreeSet::new(),
            check: None,
            dropdown: false,
            hold: false,
            note_focus: None,
            focus: None,
            highlight: None,
        }),
        "input-run-checked" => input_run(InputRun::Agent {
            frames: BTreeSet::from([frame, top, frame]),
            check: Some(
                Object::new()
                    .with("target", &target())
                    .with("frame", frame)
                    .with("uncovered", true),
            ),
            dropdown: true,
            hold: true,
            note_focus: Some(frame),
            focus: Some(FrameTarget {
                frame,
                target: target(),
                exact: false,
            }),
            highlight: Some(3),
        }),
        "input-run-from-the-viewer" => input_run(InputRun::Viewer { stop: None }),
        "input-run-stoppable" => input_run(InputRun::Viewer {
            stop: Some(StopToken::new("aim-3")),
        }),
        "input-stop" => Command::InputStop {
            token: StopToken::new("aim-3"),
        },
        "input-release" => Command::InputRelease { tab: tab() },
        "input-close-choosers-on-press" => Command::InputCloseChoosersOnPress { tab: tab(), frame },
        "input-keep-choosers" => Command::InputKeepChoosers { tab: tab(), frame },
        "upload-arm" => Command::UploadArm {
            tab: tab(),
            frame,
            name: "é report.pdf".to_owned(),
            content: betake_adapter_protocol::Bytes::from_static(b"\x00\xfb\xff%PDF-1.7\n"),
        },
        "upload-arm-empty-file" => Command::UploadArm {
            tab: tab(),
            frame,
            name: "empty".to_owned(),
            content: betake_adapter_protocol::Bytes::new(),
        },
        "upload-answered" => Command::UploadAnswered {
            tab: tab(),
            frame,
            window: 12_884_901_890_u64.into(),
        },
        "upload-answered-without-a-window" => Command::UploadAnswered {
            tab: tab(),
            frame,
            window: Json::Null,
        },
        "upload-disarm" => Command::UploadDisarm { tab: tab(), frame },
        "pan-alike" => Command::PanAlike {
            tab: tab(),
            pointer: point(10.5, 20.0),
            finger: point(300.0, 410.25),
        },
        "field-focused" => Command::FieldFocused { tab: tab() },
        "field-paste" => Command::FieldPaste {
            tab: tab(),
            text: "pasted\ntext é".to_owned(),
        },
        "field-fill" => Command::FieldFill {
            tab: tab(),
            username: Some("user".to_owned()),
            password: Some("secret".to_owned()),
            code: Some("123456".to_owned()),
        },
        "field-fill-code-only" => Command::FieldFill {
            tab: tab(),
            username: None,
            password: None,
            code: Some("123456".to_owned()),
        },
        "stream-start-encoded" => Command::StreamStart {
            stream: stream(1),
            tab: tab(),
            start: StreamStart::Encoded {
                codec: Codec::H264,
                stills: true,
                profile: Profile::ConstrainedBaseline,
                tuning: StreamTuning {
                    bitrate: Some(2_000_000),
                    max_fps: Some(30),
                    width: Some(756),
                    height: Some(491),
                },
            },
        },
        "stream-start-stills-only" => Command::StreamStart {
            stream: stream(2),
            tab: tab(),
            start: StreamStart::Encoded {
                codec: Codec::Png,
                stills: false,
                profile: Profile::ConstrainedHigh,
                tuning: StreamTuning::default(),
            },
        },
        "stream-start-frames" => Command::StreamStart {
            stream: stream(3),
            tab: tab(),
            start: StreamStart::Frames {
                size: Size {
                    width: 1920,
                    height: 1080,
                },
                quality: finite(0.7),
                interval_ms: finite(1000.0 / 30.0),
                snapshot_spacing: 10,
                source: FrameSource::Snapshot,
            },
        },
        "stream-control-bitrate-and-keyframe" => control(StreamChange {
            tuning: StreamTuning {
                bitrate: Some(500_000),
                ..StreamTuning::default()
            },
            keyframe: true,
            ..StreamChange::default()
        }),
        "stream-control-crop" => control(StreamChange {
            crop: CropChange::Set(Crop {
                x: 4,
                y: 8,
                width: 640,
                height: 360,
            }),
            ..StreamChange::default()
        }),
        "stream-control-clear-crop" => control(StreamChange {
            tuning: StreamTuning {
                max_fps: Some(30),
                ..StreamTuning::default()
            },
            crop: CropChange::Clear,
            ..StreamChange::default()
        }),
        "stream-control-size" => control(StreamChange {
            tuning: StreamTuning {
                width: Some(756),
                height: Some(491),
                ..StreamTuning::default()
            },
            ..StreamChange::default()
        }),
        "stream-control-nothing" => control(StreamChange::default()),
        "stream-stop" => Command::StreamStop { stream: stream(1) },
        "window-room" => Command::WindowRoom { tab: tab() },
        "window-size" => Command::WindowSize {
            tab: tab(),
            size: Some(Size {
                width: 1280,
                height: 720,
            }),
        },
        "window-size-restore" => Command::WindowSize {
            tab: tab(),
            size: None,
        },
        "cookies-read" => Command::CookiesRead {
            domain: "example.com".to_owned(),
        },
        _ => panic!("no command is written for the request vector {name}"),
    }
}

fn clipboard_request(wait_ms: Option<u64>) -> (Command, Value) {
    let command = Command::InputCaptureClipboard {
        tab: tab(),
        frames: BTreeSet::from([FrameId::new(FRAME)]),
        steps: vec![parsed(r#"{"kind":"move","at":0.0,"x":10.5,"y":20.0}"#)],
        check: Object::new().with("frame", FRAME).with("target", &target()),
        token: StopToken::new("capture-1"),
        deadline: finite(DEADLINE),
        wait_ms,
    };
    let mut request = json!({
        "type": "request", "id": 1, "method": "input_capture_clipboard",
        "params": {
            "tab": "t1", "frames": [FRAME],
            "steps": [{"kind": "move", "at": 0.0, "x": 10.5, "y": 20.0}],
            "check": {"frame": FRAME, "target": {"$element": "element-3", "$document": "document-7"}},
            "token": "capture-1", "deadline": DEADLINE, "timeoutMs": REQUEST_TIMEOUT_MS,
        }
    });
    if let Some(wait) = wait_ms {
        request["params"]["waitMs"] = json!(wait);
    }
    (command, request)
}

#[test]
fn every_command_sends_its_recorded_request() {
    let requests = vectors("requests.json");
    let mut covered = BTreeSet::new();
    for case in cases(&requests, "cases") {
        let name = case["name"].as_str().unwrap();
        let (command, timeout_ms) = match launch_command(name) {
            Some(command) => (command, None),
            None => (request_command(name), Some(REQUEST_TIMEOUT_MS)),
        };
        let request = Request {
            id: RequestId::new(case["request"]["id"].as_u64().unwrap()).unwrap(),
            command,
            timeout_ms,
        };

        assert_eq!(json!(request.command.method().as_str()), case["method"]);
        assert_same(&request.message(), &case["request"], &case["name"]);
        assert_frame(
            &only_frame(&request.encode().unwrap()),
            &json!({"message": case["request"]}),
            &case["name"],
        );
        covered.insert(request.command.method());
    }
    for wait_ms in [None, Some(1500)] {
        let (command, expected) = clipboard_request(wait_ms);
        let request = Request {
            id: RequestId::FIRST,
            command,
            timeout_ms: Some(REQUEST_TIMEOUT_MS),
        };
        assert_frame(
            &only_frame(&request.encode().unwrap()),
            &json!({"message": expected}),
            &json!("input-capture-clipboard"),
        );
        covered.insert(request.command.method());
    }

    assert_eq!(
        Method::ALL.iter().copied().collect::<BTreeSet<_>>(),
        covered
    );
}

fn outcome(outcome: &Outcome) -> Value {
    match outcome {
        Outcome::NavigationFailed(reason) => {
            json!({"kind": "navigation_failed", "reason": reason.as_str()})
        }
        Outcome::DeadlineExpired => json!({"kind": "deadline_expired"}),
        Outcome::ViewerShown => json!({"kind": "viewer_shown"}),
        Outcome::DocumentGone => {
            json!({"kind": "observation_failed", "failure": "accessibility_capture"})
        }
        Outcome::UnsupportedCodec => json!({"kind": "unsupported_codec"}),
        Outcome::Covered(cover) => {
            let control = |control: &CoverControl| {
                json!({
                    "role": control.role,
                    "name": control.name,
                    "target": control.target.as_str(),
                })
            };
            json!({
                "kind": "covered",
                "role": cover.role,
                "name": cover.name,
                "target": cover.target.as_str(),
                "controls": cover.controls.iter().map(control).collect::<Vec<_>>(),
                "opener": cover.opener.as_ref().map(control),
                "escapable": cover.escapable,
                "passing": cover.passing,
                "scroll": cover.scroll.as_ref().map(|scroll| json!({
                    "direction": scroll.direction.as_str(),
                    "pixels": scroll.pixels,
                    "nested": scroll.nested,
                })),
            })
        }
        Outcome::Failed { code, detail } => {
            json!({"kind": "failed", "code": code.as_str(), "detail": detail})
        }
        Outcome::DriverFailure {
            stage,
            cause,
            code,
            detail,
        } => json!({
            "kind": "driver_failure",
            "stage": stage.as_str(),
            "cause": cause.as_str(),
            "code": code.as_str(),
            "detail": detail,
        }),
    }
}

#[test]
fn incoming_messages_resolve_as_python_s_channel_resolves_them() {
    let incoming = vectors("incoming.json");
    for case in cases(&incoming, "cases") {
        let name = &case["name"];
        let pending = case["pending"].as_array().unwrap();

        let resolved = match Incoming::decode(object_of(&case["message"])) {
            Incoming::Response { id, .. } if !pending.contains(&json!(id.get())) => {
                json!({"kind": "ignored"})
            }
            Incoming::Response {
                id,
                outcome: Ok(value),
            } => {
                assert!(same(&value, &case["outcome"]["value"]), "{name}: {value:?}");
                json!({"kind": "result", "id": id.get(), "value": case["outcome"]["value"]})
            }
            Incoming::Response {
                id,
                outcome: Err(error),
            } => json!({"kind": "error", "id": id.get(), "error": outcome(&error.outcome())}),
            Incoming::Event(_) => json!({"kind": "event"}),
            Incoming::Ignored => json!({"kind": "ignored"}),
        };

        assert_eq!(case["outcome"], resolved, "{name}");
    }
}

#[test]
fn every_event_the_extension_sends_decodes_to_its_variant() {
    let incoming = vectors("incoming.json");
    let mut covered = BTreeSet::new();
    for sample in cases(&incoming, "events") {
        let Incoming::Event(Ok(event)) = Incoming::decode(object_of(sample)) else {
            panic!("{sample} is not an event the adapter reads");
        };

        assert_eq!(json!(event.name().as_str()), sample["name"]);
        assert_eq!(json!(event.tab().as_str()), sample["tab"]);
        assert_eq!(Ok(&event), Event::decode(&object_of(sample)).as_ref());
        covered.insert(event.name());
    }

    assert_eq!(
        EventName::ALL.iter().copied().collect::<BTreeSet<_>>(),
        covered
    );
}

#[test]
fn every_error_class_maps_to_python_s_result() {
    let errors = vectors("errors.json");
    for case in cases(&errors, "classes") {
        let name = &case["name"];
        let error = ExtensionError::decode(&ours(&case["payload"]));

        assert_eq!(case["error"], outcome(&error.outcome()), "{name}");
        let class = case["payload"].get("class").and_then(Value::as_str);
        match (&error, class.and_then(ErrorClass::named)) {
            (ExtensionError::Other(kept), None) => {
                assert_eq!(class.unwrap_or_default(), kept, "{name}");
            }
            (ExtensionError::Other(_), Some(_)) => panic!("{name} lost its class"),
            (_, named) => assert!(named.is_some(), "{name} gained a class"),
        }
    }

    assert_eq!(errors["channel_lost"], outcome(&channel_lost()));
}

#[test]
fn every_navigation_status_maps_to_python_s_reason() {
    let errors = vectors("errors.json");
    for case in cases(&errors, "navigation") {
        let status = &case["status"];
        let payload = Object::new()
            .with("class", "navigation_failed")
            .with("status", ours(status));

        assert_eq!(
            json!({"kind": "navigation_failed", "reason": case["reason"]}),
            outcome(&ExtensionError::decode(&payload.into()).outcome()),
            "{status}"
        );
        if let Some(status) = status.as_str() {
            assert_eq!(json!(navigation_reason(status).as_str()), case["reason"]);
        }
    }
}

#[test]
fn stream_headers_are_kept_or_dropped_as_python_keeps_or_drops_them() {
    let headers = vectors("stream-headers.json");
    for case in cases(&headers, "cases") {
        let name = &case["name"];
        let Frame::Binary(frame) = only_frame(&bytes(&case["frame_hex"])) else {
            panic!("{name} is not a binary frame");
        };
        let sent = frame.payload.clone();

        let classified = match classify(frame) {
            None => json!({"kind": "dropped"}),
            Some(StreamFrame::Jpeg {
                stream,
                width,
                height,
                payload,
            }) => {
                assert_eq!(sent, payload, "{name}");
                json!({"kind": "jpeg", "stream": stream.get(), "width": width, "height": height})
            }
            Some(StreamFrame::Encoded {
                kind,
                stream,
                header,
                payload,
            }) => {
                assert_eq!(sent, payload, "{name}");
                assert_same(&header, &case["header"], name);
                let kind = match kind {
                    EncodedKind::Unit => "unit",
                    EncodedKind::Still => "still",
                };
                json!({"kind": kind, "stream": stream.get()})
            }
        };

        assert_eq!(case["outcome"], classified, "{name}");
    }
}
