#![cfg(test)]

mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use betake_adapter_protocol::types::Frame;
use betake_adapter_protocol::{
    AdapterMessage, Bytes, Call, Event, FrameLimit, FrameReader, Json, MAJOR, MAX_FRAME_BYTES,
    MINORS, MessageLimit, Object, Operation, RawMessage, RequestId, StreamId, Value, Violation,
    decode_from_adapter, decode_from_broker, ops, reflect,
};
use support::{get, list, load, object, repository, text};

pub fn hex(value: &Value) -> Vec<u8> {
    text(value)
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

pub fn attachments(value: &Value) -> Vec<Bytes> {
    list(value)
        .iter()
        .map(|blob| Bytes::from(hex(blob)))
        .collect()
}

fn root() -> PathBuf {
    repository().join(format!("fixtures/adapter/v{MAJOR}"))
}

fn manifest() -> Object {
    load(&root().join("manifest.json"))
}

fn files() -> Vec<String> {
    list(get(&manifest(), "files")).iter().map(text).collect()
}

fn pending(vector: &Object) -> impl Fn(RequestId) -> Option<Operation> + use<> {
    let operations: Vec<(i64, Operation)> = vector
        .get("operations")
        .map(|operations| {
            object(operations)
                .iter()
                .map(|(id, name)| {
                    let name = text(name);
                    (
                        id.to_string().parse().unwrap(),
                        Operation::from_name(&name).unwrap_or_else(|| panic!("{name}")),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    move |id| {
        operations
            .iter()
            .find_map(|(known, operation)| (*known == id.get()).then_some(*operation))
    }
}

fn read_one(bytes: &[u8]) -> Result<RawMessage, Violation> {
    let mut reader = FrameReader::default();
    reader.extend(bytes);
    let message = reader.next_message()?.expect("a whole message");
    assert!(reader.is_idle());
    Ok(message)
}

fn kind(raw: &RawMessage) -> String {
    raw.object().get("type").map(text).unwrap_or_default()
}

fn from_adapter(kind: &str) -> bool {
    matches!(kind, "welcome" | "refused" | "result" | "event")
}

fn round_trip(raw: &RawMessage, vector: &Object) -> Vec<u8> {
    let kind = kind(raw);
    let broker_side = (from_adapter(&kind) || kind == "violation").then(|| {
        decode_from_adapter(raw, pending(vector)).map(|message| message.encode().unwrap().to_vec())
    });
    let adapter_side = (!from_adapter(&kind))
        .then(|| decode_from_broker(raw).map(|message| message.encode().unwrap().to_vec()));
    let encodings: Vec<Vec<u8>> = broker_side
        .into_iter()
        .chain(adapter_side)
        .map(|decoded| decoded.unwrap_or_else(|violation| panic!("{violation}")))
        .collect();
    assert!(encodings.windows(2).all(|pair| pair[0] == pair[1]));
    encodings.into_iter().next().unwrap()
}

#[test]
fn the_vectors_speak_this_protocol_version() {
    let manifest = manifest();
    assert_eq!(text(get(&manifest, "protocol")), "betake-adapter");
    assert_eq!(get(&manifest, "major"), &Value::Integer(MAJOR.into()));
    let minors: Vec<Value> = MINORS
        .iter()
        .map(|minor| Value::Integer((*minor).into()))
        .collect();
    assert_eq!(list(get(&manifest, "minors")), minors.as_slice());
    assert_eq!(
        get(&manifest, "frame_limit_bytes"),
        &Value::Integer(i64::try_from(MAX_FRAME_BYTES).unwrap().into())
    );
    let handshake = load(&root().join("messages/handshake.json"));
    for vector in list(get(&handshake, "vectors")) {
        let vector = object(vector);
        let frame = read_one(&hex(get(vector, "bytes_hex"))).unwrap();
        assert_eq!(frame.object(), object(get(vector, "message")));
        if let Some(protocol) = frame.object().get("protocol") {
            let protocol = object(protocol);
            assert_eq!(get(protocol, "major"), get(&manifest, "major"));
            if let Some(minor) = protocol.get("minor") {
                assert!(minors.contains(minor));
            } else {
                assert_eq!(list(get(protocol, "minors")), minors.as_slice());
            }
        }
    }
}

#[test]
fn every_vector_file_is_in_the_manifest() {
    let mut present = BTreeSet::new();
    let mut directories = vec![root()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let relative = path.strip_prefix(root()).unwrap().to_str().unwrap();
                present.insert(relative.replace('\\', "/"));
            }
        }
    }
    present.remove("manifest.json");
    assert_eq!(present, files().into_iter().collect());
}

#[test]
fn every_value_vector_decodes_into_its_type_and_encodes_back() {
    let catalog = reflect::types();
    let mut covered = BTreeSet::new();
    for file in files().iter().filter(|file| file.starts_with("values/")) {
        let fixture = load(&root().join(file));
        let name = text(get(&fixture, "type"));
        let entry = catalog
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("no Rust type for {name}"));
        covered.insert(name.clone());
        let cases = list(get(&fixture, "cases"));
        assert!(!cases.is_empty(), "{name}");
        for (index, case) in cases.iter().enumerate() {
            let case = object(case);
            let given = attachments(get(case, "attachments_hex"));
            let (encoded, sent) = (entry.round_trip)(get(case, "value"), given.clone())
                .unwrap_or_else(|violation| panic!("{name} case {index}: {violation}"));
            assert_eq!(&encoded, get(case, "value"), "{name} case {index}");
            assert_eq!(sent, given, "{name} case {index}");
        }
    }
    let catalogued: BTreeSet<String> = catalog.iter().map(|entry| entry.name.to_owned()).collect();
    assert_eq!(covered, catalogued);
}

#[test]
fn every_message_vector_decodes_on_its_receiving_side_and_encodes_byte_for_byte() {
    let mut stream = Vec::new();
    let mut expected = Vec::new();
    for file in files().iter().filter(|file| file.starts_with("messages/")) {
        for vector in list(get(&load(&root().join(file)), "vectors")) {
            let vector = object(vector);
            let name = text(get(vector, "name"));
            let bytes = hex(get(vector, "bytes_hex"));
            let raw = read_one(&bytes).unwrap_or_else(|violation| panic!("{name}: {violation}"));
            assert_eq!(
                raw.attachments(),
                attachments(get(vector, "attachments_hex")).as_slice(),
                "{name}"
            );
            assert_eq!(round_trip(&raw, vector), bytes, "{file}:{name}");
            if let Some(received) = vector.get("received_hex") {
                let received = read_one(&hex(received))
                    .unwrap_or_else(|violation| panic!("{name}: {violation}"));
                assert_eq!(round_trip(&received, vector), bytes, "{file}:{name}");
            }
            stream.extend_from_slice(&bytes);
            expected.push(raw);
        }
    }
    let mut reader = FrameReader::default();
    let mut pieces = Vec::new();
    for piece in stream.chunks(7) {
        reader.extend(piece);
        while let Some(raw) = reader.next_message().unwrap() {
            pieces.push(raw);
        }
    }
    assert!(reader.is_idle());
    assert_eq!(pieces, expected);
}

#[test]
fn every_invalid_vector_is_refused_with_its_reason() {
    let vectors = load(&root().join("invalid.json"));
    for vector in list(get(&vectors, "vectors")) {
        let vector = object(vector);
        let name = text(get(vector, "name"));
        let reason = text(get(vector, "reason"));
        let refused = read_one(&hex(get(vector, "bytes_hex"))).and_then(|raw| {
            let kind = kind(&raw);
            if from_adapter(&kind) {
                decode_from_adapter(&raw, pending(vector)).map(drop)
            } else {
                decode_from_broker(&raw).map(drop)
            }
        });
        assert_eq!(
            refused.map_err(|violation| violation.reason()),
            Err(reason.as_str()),
            "{name}"
        );
    }
}

#[test]
fn a_page_script_result_nested_to_the_frame_limit_decodes_on_a_small_stack() {
    let depth = 990;
    let payload = format!(
        r#"{{"type":"result","request_id":1,"status":"succeeded","result":{}{}}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    );
    let mut bytes = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(payload.as_bytes());
    let raw = read_one(&bytes).unwrap();
    let pending = |id: RequestId| (id == RequestId::MIN).then_some(Operation::RunPageScript);
    let decoded = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn_scoped(scope, || decode_from_adapter(&raw, pending))
            .unwrap()
            .join()
            .unwrap()
    });
    let AdapterMessage::Reply(reply) = decoded.unwrap() else {
        panic!("not a reply");
    };
    let Ok(Ok(mut json)) = ops::RunPageScript::claim(Box::new(reply.outcome)) else {
        panic!("not a page script result");
    };
    let mut nested = 0;
    while let Json::Array(mut items) = json {
        nested += 1;
        json = items.pop().unwrap_or(Json::Null);
    }
    assert_eq!(nested, depth);
}

fn page_script_result(result: &str) -> RawMessage {
    let payload =
        format!(r#"{{"type":"result","request_id":1,"status":"succeeded","result":{result}}}"#);
    let mut bytes = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(payload.as_bytes());
    read_one(&bytes).unwrap()
}

fn on_a_small_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn_scoped(scope, work)
            .unwrap()
            .join()
            .unwrap()
    })
}

fn page_script(raw: &RawMessage) -> Result<Json, Violation> {
    let pending = |id: RequestId| (id == RequestId::MIN).then_some(Operation::RunPageScript);
    let AdapterMessage::Reply(reply) = decode_from_adapter(raw, pending)? else {
        panic!("not a reply");
    };
    let Ok(Ok(json)) = ops::RunPageScript::claim(Box::new(reply.outcome)) else {
        panic!("not a page script result");
    };
    Ok(json)
}

#[test]
fn a_page_script_result_refused_after_a_deep_item_is_discarded_on_a_small_stack() {
    let depth = 988;
    let raw = page_script_result(&format!(
        "[{}{},9223372036854775808]",
        "[".repeat(depth),
        "]".repeat(depth)
    ));
    let refused = on_a_small_stack(|| page_script(&raw).map(drop));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "run_page_script result.result.an integer is beyond 64 bits"
    );
}

#[test]
fn a_deep_page_script_result_is_cloned_compared_formatted_and_dropped_on_a_small_stack() {
    let depth = 990;
    let raw = page_script_result(&format!(
        "{}{{\"key\":[1,2.5,\"text\",true,null]}}{}",
        "[".repeat(depth - 1),
        "]".repeat(depth - 1)
    ));
    let (value, equal, debug) = on_a_small_stack(|| {
        let json = page_script(&raw).unwrap();
        let copy = json.clone();
        let equal = json == copy && copy != Json::Null;
        let debug = format!("{json:?}");
        (json.to_value(), equal, debug)
    });
    assert!(equal);
    assert_eq!(
        debug,
        format!(
            "{}{{\"key\": [1, 2.5, \"text\", true, null]}}{}",
            "[".repeat(depth - 1),
            "]".repeat(depth - 1)
        )
    );
    let expected = raw.object().get("result").unwrap();
    assert_eq!(&value, expected);
}

#[test]
fn a_frame_past_the_message_limit_is_refused_at_its_length() {
    let jpeg = Bytes::from_static(b"jpeg");
    let event = Event::StreamFrame {
        stream: StreamId(7),
        frame: Frame {
            jpeg: jpeg.clone(),
            width: 1,
            height: 1,
        },
    };
    let bytes = event.encode().unwrap().to_vec();
    let head = bytes.len() - 2 * 4 - jpeg.len();
    let mut reader = FrameReader::new(
        FrameLimit::MAX,
        MessageLimit::new(head + jpeg.len() - 1).unwrap(),
    );
    reader.extend(&bytes[..bytes.len() - jpeg.len()]);
    assert_eq!(
        reader
            .next_message()
            .map_err(|violation| violation.reason()),
        Err("frame_too_large")
    );
}

#[test]
fn a_captured_secret_never_shows_in_debug_output() {
    let secret = "sk_live_9f8e7d6c5b4a3210";
    let payload = format!(
        r#"{{"type":"result","request_id":1,"status":"succeeded","result":{{"status":"captured","source":"clipboard","value":"{secret}"}}}}"#
    );
    let mut bytes = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(payload.as_bytes());
    let raw = read_one(&bytes).unwrap();
    let pending = |id: RequestId| (id == RequestId::MIN).then_some(Operation::CaptureSecret);
    let AdapterMessage::Reply(reply) = decode_from_adapter(&raw, pending).unwrap() else {
        panic!("not a reply");
    };
    assert!(!format!("{reply:?}").contains(secret));
    let Ok(Ok(result)) = ops::CaptureSecret::claim(Box::new(reply.outcome)) else {
        panic!("not a capture result");
    };
    assert!(!format!("{result:?} {result:#?}").contains(secret));
    assert_eq!(
        Some(secret),
        result
            .value
            .as_ref()
            .map(betake_adapter_protocol::SecretText::as_str)
    );
    assert_eq!(
        result.status,
        betake_adapter_protocol::types::CaptureSecretStatus::Captured
    );
}

#[test]
fn a_capture_secret_value_that_is_not_a_string_is_refused_without_its_value() {
    let payload = r#"{"type":"result","request_id":1,"status":"succeeded","result":{"status":"captured","source":"dom","value":918273645}}"#;
    let mut bytes = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(payload.as_bytes());
    let raw = read_one(&bytes).unwrap();
    let pending = |id: RequestId| (id == RequestId::MIN).then_some(Operation::CaptureSecret);
    let violation = decode_from_adapter(&raw, pending).unwrap_err();
    assert!(!format!("{violation} {violation:?}").contains("918273645"));
}
