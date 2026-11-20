use std::path::PathBuf;

use betake_protocol::{FrameDecoder, MAX_FRAME_BYTES, decode_frame, encode_frame};
use serde_json::Value;

fn vectors() -> Option<Value> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/protocol/frame-codec.json");
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn bytes(hex: &Value) -> Option<Vec<u8>> {
    hex.as_str()?
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn entries<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
    vectors[section].as_array().map_or(&[], Vec::as_slice)
}

#[test]
fn the_frame_limit_matches_python() {
    let vectors = vectors().unwrap();
    assert_eq!(
        Some(MAX_FRAME_BYTES as u64),
        vectors["frame_limit_bytes"].as_u64()
    );
}

#[test]
fn decoding_and_reencoding_agrees_with_python() {
    let vectors = vectors().unwrap();
    let decode = entries(&vectors, "decode");
    assert!(!decode.is_empty());
    for entry in decode {
        let name = &entry["name"];
        let decoded = decode_frame(&bytes(&entry["frame_hex"]).unwrap());
        match (&entry["encoded_hex"], &entry["violation"]) {
            (encoded @ Value::String(_), Value::Null) => {
                let message = decoded.unwrap_or_else(|violation| panic!("{name}: {violation}"));
                assert_eq!(
                    bytes(encoded).unwrap(),
                    encode_frame(&message).unwrap(),
                    "{name}"
                );
            }
            (Value::Null, Value::String(reason)) => {
                assert_eq!(
                    Err(reason.as_str()),
                    decoded.map(|_| ()).map_err(|violation| violation.reason()),
                    "{name}"
                );
            }
            (encoded, violation) => panic!("{name}: neither outcome in {encoded} {violation}"),
        }
    }
}

#[test]
fn floats_print_as_python_repr_does() {
    let vectors = vectors().unwrap();
    let floats = entries(&vectors, "float_repr");
    assert!(!floats.is_empty());
    for text in floats {
        let text = text.as_str().unwrap();
        let payload = format!("{{\"a\":{text}}}");
        let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
        let frame = [&length, payload.as_bytes()].concat();
        let encoded = encode_frame(&decode_frame(&frame).unwrap()).unwrap();
        assert_eq!(
            Ok(payload.as_str()),
            std::str::from_utf8(&encoded[length.len()..])
        );
    }
}

#[test]
fn streaming_agrees_with_python() {
    let vectors = vectors().unwrap();
    let streams = entries(&vectors, "stream");
    assert!(!streams.is_empty());
    for entry in streams {
        let name = &entry["name"];
        let limit = usize::try_from(entry["frame_limit_bytes"].as_u64().unwrap()).unwrap();
        let mut decoder = FrameDecoder::new(limit);
        let chunks = entries(entry, "chunks_hex");
        let feeds = entries(entry, "feeds");
        assert_eq!(chunks.len(), feeds.len(), "{name}");
        for (index, (chunk, feed)) in chunks.iter().zip(feeds).enumerate() {
            let outcome = decoder.feed(&bytes(chunk).unwrap());
            match (&feed["messages_hex"], &feed["violation"]) {
                (Value::Array(expected), Value::Null) => {
                    let messages =
                        outcome.unwrap_or_else(|violation| panic!("{name} {index}: {violation}"));
                    let encoded: Vec<Vec<u8>> = messages
                        .iter()
                        .map(|message| encode_frame(message).unwrap())
                        .collect();
                    let expected: Option<Vec<Vec<u8>>> = expected.iter().map(bytes).collect();
                    assert_eq!(expected.unwrap(), encoded, "{name} {index}");
                }
                (Value::Null, Value::String(reason)) => {
                    assert_eq!(
                        Err(reason.as_str()),
                        outcome.map(|_| ()).map_err(|violation| violation.reason()),
                        "{name} {index}"
                    );
                }
                (messages, violation) => {
                    panic!("{name} {index}: neither outcome in {messages} {violation}")
                }
            }
        }
    }
}
