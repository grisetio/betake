#![cfg(test)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const FAKE_ADAPTER: &str = env!("CARGO_BIN_EXE_betake-fake-adapter");
const HELLO: &str =
    r#"{"type":"hello","protocol":{"name":"betake-adapter","major":5,"minors":[0]}}"#;
const PNG: &str = "89504e470d0a1a0a";
const SCRIPT: &str = r#"{
  "welcome": {"engine": {"name": "fake", "version": "1"}, "capabilities": ["core", "view", "frame_stream"]},
  "after_welcome": [{"event": "launch_configuration", "data": {"configuration": null}}],
  "replies": [
    {
      "operation": "create_tab",
      "arguments": {"url": "https://example.test/"},
      "send": [{"event": "page_loaded", "data": {"tab_id": "tab-1", "load": {"url": "https://example.test/", "status": 200}}}],
      "result": {"tab_id": "tab-1", "url": "https://example.test/", "title": "Example"}
    },
    {
      "operation": "capture_view",
      "result": {"png": 0, "width": 1, "height": 1, "marks": [{"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}],
                 "clickables": [], "origin": {"x": 0.0, "y": 0.0}, "scroll": {"x": 0.0, "y": 0.0}, "media": [],
                 "redactions": []},
      "attachments_hex": ["89504e470d0a1a0a"]
    },
    {"operation": "stream_frames_open", "result": null, "await_cancel": true}
  ]
}"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fake-adapter-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.path(name))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut framed = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    framed.extend_from_slice(payload);
    framed
}

fn messages(texts: &[&str]) -> Vec<u8> {
    texts
        .iter()
        .flat_map(|text| frame(text.as_bytes()))
        .collect()
}

fn shown(stdout: &[u8]) -> Vec<String> {
    let mut rest = stdout;
    let mut frames = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let (payload, after) =
            after.split_at(usize::try_from(u32::from_be_bytes(*length)).unwrap());
        frames.push(match std::str::from_utf8(payload) {
            Ok(text) if text.starts_with('{') => text.to_owned(),
            _ => format!("hex:{}", hex(payload)),
        });
        rest = after;
    }
    assert!(rest.is_empty(), "the output ends inside a frame");
    frames
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2).unwrap(), 16).unwrap())
        .collect()
}

fn adapter(arguments: &[&Path], input: &[u8]) -> Output {
    let mut child = Command::new(FAKE_ADAPTER)
        .args(arguments)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn run(scratch: &Scratch, script: &str, input: &[u8]) -> (Output, Vec<String>) {
    let script = scratch.write("script.json", script);
    let record = scratch.path("record.jsonl");
    let output = adapter(&[&script, Path::new("--record"), &record], input);
    (output, scratch.lines("record.jsonl"))
}

fn request(id: u32, operation: &str, arguments: &str) -> String {
    format!(
        r#"{{"type":"request","request_id":{id},"operation":"{operation}","deadline_ms":30000,"arguments":{arguments}}}"#
    )
}

#[test]
fn a_script_answers_requests_sends_events_on_cue_and_records_them() {
    let scratch = Scratch::new("tour");
    let create = request(
        1,
        "create_tab",
        r#"{"url":"https://example.test/","tab_id":null,"jar":null}"#,
    );
    let capture = request(
        2,
        "capture_view",
        r#"{"tab_id":"tab-1","target":null,"marks":["e1"],"media":[],"region":null,"redact_targets":[]}"#,
    );
    let stream = request(3, "stream_frames_open", r#"{"tab_id":"tab-1"}"#);
    let title = request(4, "get_title", r#"{"tab_id":"tab-1"}"#);
    let cancel = r#"{"type":"cancel","request_id":3}"#;

    let (output, record) = run(
        &scratch,
        SCRIPT,
        &messages(&[HELLO, &create, &capture, &stream, &title, cancel]),
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        shown(&output.stdout),
        [
            r#"{"type":"welcome","protocol":{"name":"betake-adapter","major":5,"minor":0},"engine":{"name":"fake","version":"1"},"capabilities":["core","view","frame_stream"]}"#,
            r#"{"type":"event","event":"launch_configuration","data":{"configuration":null}}"#,
            r#"{"type":"event","event":"page_loaded","data":{"tab_id":"tab-1","load":{"url":"https://example.test/","status":200}}}"#,
            r#"{"type":"result","request_id":1,"status":"succeeded","result":{"tab_id":"tab-1","url":"https://example.test/","title":"Example"}}"#,
            r#"{"type":"result","request_id":2,"status":"succeeded","result":{"png":0,"width":1,"height":1,"marks":[{"x":0.0,"y":0.0,"width":1.0,"height":1.0}],"clickables":[],"origin":{"x":0.0,"y":0.0},"scroll":{"x":0.0,"y":0.0},"media":[],"redactions":[]},"attachments":1}"#,
            &format!("hex:{PNG}"),
            r#"{"type":"result","request_id":4,"status":"failed","error":{"kind":"unexpected","detail":"the script has no reply for get_title"}}"#,
            r#"{"type":"result","request_id":3,"status":"failed","error":{"kind":"cancelled"}}"#,
        ]
    );
    assert_eq!(
        record,
        [
            r#"{"received": {"type": "hello", "protocol": {"name": "betake-adapter", "major": 5, "minors": [0]}}, "attachments_hex": []}"#,
            r#"{"received": {"type": "request", "request_id": 1, "operation": "create_tab", "deadline_ms": 30000, "arguments": {"url": "https://example.test/", "tab_id": null, "jar": null}}, "attachments_hex": []}"#,
            r#"{"received": {"type": "request", "request_id": 2, "operation": "capture_view", "deadline_ms": 30000, "arguments": {"tab_id": "tab-1", "target": null, "marks": ["e1"], "media": [], "region": null, "redact_targets": []}}, "attachments_hex": []}"#,
            r#"{"received": {"type": "request", "request_id": 3, "operation": "stream_frames_open", "deadline_ms": 30000, "arguments": {"tab_id": "tab-1"}}, "attachments_hex": []}"#,
            r#"{"received": {"type": "request", "request_id": 4, "operation": "get_title", "deadline_ms": 30000, "arguments": {"tab_id": "tab-1"}}, "attachments_hex": []}"#,
            r#"{"received": {"type": "cancel", "request_id": 3}, "attachments_hex": []}"#,
        ]
    );
}

#[test]
fn events_on_cue_name_their_request_and_an_exit_step_ends_without_a_result() {
    let scratch = Scratch::new("exit");
    let script = r#"{"replies": [{"operation": "click", "send": [{"event": "input_visible", "data": {"request_id": "$request_id", "nested": ["$request_id"]}}], "exit": 3}]}"#;
    let click = r#"{"type":"request","request_id":9,"operation":"click","deadline_ms":500,"arguments":{"tab_id":"tab-1","target":"e4","point":null}}"#;

    let (output, record) = run(&scratch, script, &messages(&[HELLO, click, HELLO]));

    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        shown(&output.stdout).get(1..),
        Some(
            &[
                r#"{"type":"event","event":"input_visible","data":{"request_id":9,"nested":[9]}}"#
                    .to_owned()
            ][..]
        )
    );
    assert_eq!(record.len(), 2);
    assert!(record[1].contains(r#""deadline_ms": 500"#));
}

#[test]
fn an_await_sync_reply_waits_for_the_next_sync_unless_it_is_cancelled() {
    let scratch = Scratch::new("sync");
    let script = r#"{"replies": [
        {"operation": "get_url", "result": "about:blank", "await_sync": true},
        {"operation": "get_title", "result": "Held", "await_sync": true}
    ]}"#;
    let url =
        r#"{"type":"request","request_id":1,"operation":"get_url","arguments":{"tab_id":"tab-1"}}"#;
    let title = r#"{"type":"request","request_id":2,"operation":"get_title","arguments":{"tab_id":"tab-1"}}"#;
    let cancel = r#"{"type":"cancel","request_id":2}"#;
    let sync = r#"{"type":"request","request_id":3,"operation":"sync","arguments":{}}"#;

    let (output, _) = run(
        &scratch,
        script,
        &messages(&[HELLO, url, title, cancel, sync]),
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        shown(&output.stdout).get(1..).unwrap(),
        [
            r#"{"type":"result","request_id":2,"status":"failed","error":{"kind":"cancelled"}}"#,
            r#"{"type":"result","request_id":1,"status":"succeeded","result":"about:blank"}"#,
            r#"{"type":"result","request_id":3,"status":"succeeded","result":null}"#,
        ]
    );
}

fn tour_input(sent: &str) -> Vec<u8> {
    let mut input = Vec::new();
    for line in sent.lines() {
        let (received, attachments) = line
            .strip_prefix(r#"{"received": "#)
            .and_then(|rest| rest.rsplit_once(r#", "attachments_hex": "#))
            .unwrap();
        let attachments: Vec<String> =
            serde_json::from_str(attachments.strip_suffix('}').unwrap()).unwrap();
        let received = if attachments.is_empty() {
            received.to_owned()
        } else {
            format!(
                "{}, \"attachments\": {}}}",
                received.strip_suffix('}').unwrap(),
                attachments.len()
            )
        };
        input.extend(frame(received.as_bytes()));
        for blob in attachments {
            input.extend(frame(&unhex(&blob)));
        }
    }
    input
}

fn tour_expected(expected: &str) -> Vec<String> {
    let mut frames = Vec::new();
    for line in expected
        .lines()
        .filter(|line| !line.starts_with(r#"{"type":"exit""#))
    {
        let parsed: Value = serde_json::from_str(line).unwrap();
        let mut line = line.to_owned();
        if let Some(operation) = parsed["operation"].as_str() {
            line = line.replace(&format!(r#""operation":"{operation}","#), "");
        }
        let attachments = parsed["attachments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(at) = line.find(r#","attachments":["#) {
            line = format!(
                "{},\"attachments\":{}}}",
                line.get(..at).unwrap(),
                attachments.len()
            );
        }
        frames.push(line);
        for attachment in attachments {
            frames.push(format!("bytes:{}", attachment["bytes"]));
        }
    }
    frames
}

#[test]
fn the_checked_in_tour_replays_byte_for_byte() {
    let tour = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tour");
    let read = |name: &str| fs::read_to_string(tour.join(name)).unwrap();
    let sent = read("sent.jsonl");
    let script = read("fake.json").replacen(r#""welcome": {"#, r#""welcome": {"major": 1,"#, 1);
    let scratch = Scratch::new("checked-in-tour");

    let (output, record) = run(&scratch, &script, &tour_input(&sent));

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let replies: Vec<String> = shown(&output.stdout)
        .into_iter()
        .map(|frame| match frame.strip_prefix("hex:") {
            Some(blob) => format!("bytes:{}", blob.len() / 2),
            None => frame,
        })
        .collect();
    assert_eq!(replies, tour_expected(&read("expected.jsonl")));
    assert_eq!(record, sent.lines().collect::<Vec<_>>());
}

#[test]
fn a_launch_directory_gives_each_launch_its_record_the_latest_script_and_an_end_marker() {
    let scratch = Scratch::new("launches");
    let script = |version: &str| {
        format!(r#"{{"welcome": {{"engine": {{"name": "fake", "version": "{version}"}}}}}}"#)
    };
    scratch.write("script-1.json", &script("first"));
    scratch.write("script-3.json", &script("third"));
    let launch_dir = scratch.0.clone();

    let versions: Vec<String> = (1..=4)
        .map(|_| {
            let output = adapter(
                &[Path::new("--launch-dir"), &launch_dir],
                &messages(&[HELLO]),
            );
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let welcome: Value = serde_json::from_str(&shown(&output.stdout)[0]).unwrap();
            welcome["engine"]["version"].as_str().unwrap().to_owned()
        })
        .collect();

    assert_eq!(versions, ["first", "first", "third", "third"]);
    for launch in 1..=4 {
        let asked = scratch.path(&format!("asked-{launch}.jsonl"));
        assert_eq!(
            fs::metadata(&asked).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(scratch.lines(&format!("asked-{launch}.jsonl")).len(), 1);
        assert!(scratch.path(&format!("ended-{launch}")).is_file());
    }
}

#[test]
fn a_launch_that_fails_still_marks_its_end() {
    let scratch = Scratch::new("failed-launch");
    fs::write(scratch.path("asked-1.jsonl"), "").unwrap();
    let launch_dir = scratch.0.clone();

    let output = adapter(&[Path::new("--launch-dir"), &launch_dir], b"");

    assert_eq!(output.status.code(), Some(1));
    assert!(!scratch.path("ended-1").exists());
    assert!(scratch.path("asked-2.jsonl").is_file());
    assert!(scratch.path("ended-2").is_file());
}

#[test]
fn only_a_hello_with_a_shared_major_and_minor_is_welcomed() {
    let scratch = Scratch::new("handshakes");
    let script = r#"{"welcome": {"minors": [0, 1, 3]}}"#;
    let cases = [
        (
            r#"{"type":"hello","protocol":{"name":"betake-adapter","major":5,"minors":[3,1,7]}}"#,
            Some(0),
            r#"{"type":"welcome","protocol":{"name":"betake-adapter","major":5,"minor":3},"engine":{"name":"fake","version":"0"},"capabilities":["core"]}"#,
        ),
        (
            r#"{"type":"hello","protocol":{"name":"betake-adapter","major":4,"minors":[0,1]}}"#,
            Some(1),
            r#"{"type":"refused","error":{"code":"incompatible_protocol","detail":"the fake adapter speaks major 5"}}"#,
        ),
        (
            r#"{"type":"hello","protocol":{"name":"betake-adapter","major":5,"minors":[5]}}"#,
            Some(1),
            r#"{"type":"refused","error":{"code":"incompatible_protocol","detail":"the fake adapter speaks major 5"}}"#,
        ),
        (
            r#"{"type":"hello","protocol":{"name":"other","major":5,"minors":[0]}}"#,
            Some(1),
            r#"{"type":"violation","reason":"invalid_handshake","detail":"expected a hello for betake-adapter"}"#,
        ),
        (
            r#"{"type":"request","request_id":1}"#,
            Some(1),
            r#"{"type":"violation","reason":"invalid_handshake","detail":"expected a hello for betake-adapter"}"#,
        ),
    ];
    for (hello, code, reply) in cases {
        let (output, record) = run(&scratch, script, &messages(&[hello]));
        assert_eq!(output.status.code(), code, "{hello}");
        assert_eq!(shown(&output.stdout), [reply], "{hello}");
        assert_eq!(record.len(), 1);
    }
}

#[test]
fn replies_match_on_given_arguments_repeat_when_asked_and_fail_with_their_error() {
    let scratch = Scratch::new("replies");
    let script = r#"{"replies": [
        {"operation": "get_url", "arguments": {"tab_id": "tab-2"}, "result": "two", "repeat": true},
        {"operation": "get_url", "result": "any"},
        {"operation": "click", "error": {"kind": "stale", "request": "$request_id"}, "result": "ignored", "attachments_hex": ["00"]},
        {"operation": "sync", "result": {"synced": "$request_id"}, "attachments_hex": ["de ad", ""]}
    ]}"#;
    let url = |id: u32, tab: &str| {
        format!(
            r#"{{"type":"request","request_id":{id},"operation":"get_url","arguments":{{"tab_id":"{tab}"}}}}"#
        )
    };
    let click = r#"{"type":"request","request_id":5,"operation":"click","arguments":{}}"#;
    let sync = |id: u32| {
        format!(r#"{{"type":"request","request_id":{id},"operation":"sync","arguments":{{}}}}"#)
    };

    let (output, _) = run(
        &scratch,
        script,
        &messages(&[
            HELLO,
            &url(1, "tab-2"),
            &url(2, "tab-2"),
            &url(3, "tab-1"),
            &url(4, "tab-1"),
            click,
            &sync(6),
            &sync(7),
        ]),
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        shown(&output.stdout).get(1..).unwrap(),
        [
            r#"{"type":"result","request_id":1,"status":"succeeded","result":"two"}"#,
            r#"{"type":"result","request_id":2,"status":"succeeded","result":"two"}"#,
            r#"{"type":"result","request_id":3,"status":"succeeded","result":"any"}"#,
            r#"{"type":"result","request_id":4,"status":"failed","error":{"kind":"unexpected","detail":"the script has no reply for get_url"}}"#,
            r#"{"type":"result","request_id":5,"status":"failed","error":{"kind":"stale","request":5}}"#,
            r#"{"type":"result","request_id":6,"status":"succeeded","result":{"synced":6},"attachments":2}"#,
            "hex:dead",
            "hex:",
            r#"{"type":"result","request_id":7,"status":"succeeded","result":null}"#,
        ]
    );
}

#[test]
fn attachments_sent_to_the_adapter_are_recorded_in_hex_and_text_is_kept_as_python_writes_it() {
    let scratch = Scratch::new("attachments");
    let upload = "{\"type\":\"request\",\"request_id\":1,\"operation\":\"upload\",\"arguments\":{\"name\":\"\u{e9}\\u00e9\\ud83d\\ude00\",\"big\":1e16,\"small\":0.00001},\"attachments\":2}";
    let mut input = messages(&[HELLO, upload]);
    input.extend(frame(b"hello"));
    input.extend(frame(b""));

    let (output, record) = run(
        &scratch,
        r#"{"replies": [{"operation": "upload"}]}"#,
        &input,
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        record[1],
        r#"{"received": {"type": "request", "request_id": 1, "operation": "upload", "arguments": {"name": "\u00e9\u00e9\ud83d\ude00", "big": 1e+16, "small": 1e-05}}, "attachments_hex": ["68656c6c6f", ""]}"#
    );
    assert_eq!(
        shown(&output.stdout)[1],
        r#"{"type":"result","request_id":1,"status":"succeeded","result":null}"#
    );
}

#[test]
fn a_message_that_is_neither_request_nor_cancel_is_a_violation() {
    let scratch = Scratch::new("violation");

    let (output, _) = run(&scratch, "{}", &messages(&[HELLO, r#"{"type":"event"}"#]));

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        shown(&output.stdout)[1],
        r#"{"type":"violation","reason":"invalid_message","detail":"the fake adapter reads requests and cancels"}"#
    );
}

#[test]
fn input_that_ends_inside_a_frame_ends_the_run_and_input_that_is_no_json_fails_it() {
    let scratch = Scratch::new("ends");
    let mut truncated = messages(&[HELLO]);
    truncated.extend(&frame(b"{\"type\":\"cancel\"}")[..6]);
    let (ended, record) = run(&scratch, "{}", &truncated);
    assert_eq!(ended.status.code(), Some(0));
    assert_eq!(record.len(), 1);

    let (failed, _) = run(&scratch, "{}", &messages(&[HELLO, "{not json"]));
    assert_eq!(failed.status.code(), Some(1));
    assert!(!failed.stderr.is_empty());

    let (silent, record) = run(&scratch, "{}", b"");
    assert_eq!((silent.status.code(), silent.stdout.len()), (Some(0), 0));
    assert!(record.is_empty());
}

#[test]
fn arguments_that_name_no_script_are_a_usage_error() {
    let scratch = Scratch::new("usage");
    let script = scratch.write("script.json", "{}");
    for arguments in [
        vec![],
        vec![Path::new("--record")],
        vec![
            script.as_path(),
            Path::new("--launch-dir"),
            scratch.0.as_path(),
        ],
        vec![script.as_path(), Path::new("--bogus")],
    ] {
        assert_eq!(
            adapter(&arguments, b"").status.code(),
            Some(2),
            "{arguments:?}"
        );
    }
    let record = scratch.path("abbreviated.jsonl");
    let abbreviated = format!("--rec={}", record.display());
    let output = adapter(
        &[
            &script,
            Path::new(&abbreviated),
            Path::new("--config"),
            Path::new("ignored"),
        ],
        &messages(&[HELLO]),
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(scratch.lines("abbreviated.jsonl").len(), 1);
}
