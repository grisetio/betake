use betake_adapter_protocol::{Bytes, BytesMut};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::event::Event as FirefoxEvent;
use betake_firefox::wire::incoming::Incoming;
use betake_firefox::wire::json::{Json, Object as WireObject};
use betake_protocol::{Integer, JsonString, Object, Value, decode_payload, encode_frame};

use crate::failure::Failure;

pub const PROTOCOL_NAME: &str = "betake-firefox";
pub const SUPPORTED_VERSIONS: &[i64] = &[1];
pub const CHANNEL_ENV: &str = "BETAKE_FIREFOX_CHANNEL";
pub const CHANNEL_NAME: &str = "channel";
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const HEADER_BYTES: usize = 5;
const LENGTH_BYTES: usize = 4;
const MESSAGE_KIND: u8 = 1;
const BINARY_KIND: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("a frame is too large")]
    TooLarge,
    #[error("a frame has an unknown kind")]
    UnknownKind,
    #[error("a binary frame has no header")]
    NoBinaryHeader,
    #[error("a binary frame header overruns its frame")]
    BinaryHeaderOverrun,
    #[error("a frame is not a JSON object")]
    NotAnObject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Message(Bytes),
    Binary { header: Bytes, payload: Bytes },
}

fn frame(kind: u8, parts: &[&[u8]]) -> Result<Vec<u8>, WireError> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    if length > MAX_FRAME_BYTES {
        return Err(WireError::TooLarge);
    }
    let declared = u32::try_from(length).map_err(|_| WireError::TooLarge)?;
    let mut out = Vec::with_capacity(HEADER_BYTES + length);
    out.extend_from_slice(&declared.to_be_bytes());
    out.push(kind);
    parts.iter().for_each(|part| out.extend_from_slice(part));
    Ok(out)
}

pub fn encode_message(json: &[u8]) -> Result<Vec<u8>, WireError> {
    frame(MESSAGE_KIND, &[json])
}

pub fn encode_binary(header: &[u8], payload: &[u8]) -> Result<Vec<u8>, WireError> {
    let head = u32::try_from(header.len()).map_err(|_| WireError::TooLarge)?;
    frame(BINARY_KIND, &[&head.to_be_bytes(), header, payload])
}

#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffer: BytesMut,
}

impl FrameDecoder {
    pub fn buffer_mut(&mut self) -> &mut BytesMut {
        &mut self.buffer
    }

    pub fn extend(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    pub fn next_frame(&mut self) -> Result<Option<Frame>, WireError> {
        let Some((prefix, rest)) = self.buffer.split_first_chunk::<LENGTH_BYTES>() else {
            return Ok(None);
        };
        let Some(kind) = rest.first().copied() else {
            return Ok(None);
        };
        let length = usize::try_from(u32::from_be_bytes(*prefix))
            .ok()
            .filter(|length| *length <= MAX_FRAME_BYTES)
            .ok_or(WireError::TooLarge)?;
        if self.buffer.len() < HEADER_BYTES + length {
            self.buffer
                .reserve(HEADER_BYTES + length - self.buffer.len());
            return Ok(None);
        }
        let mut body = self.buffer.split_to(HEADER_BYTES + length).freeze();
        let _ = body.split_to(HEADER_BYTES);
        match kind {
            MESSAGE_KIND => Ok(Some(Frame::Message(body))),
            BINARY_KIND => {
                let prefix = body
                    .first_chunk::<LENGTH_BYTES>()
                    .ok_or(WireError::NoBinaryHeader)?;
                let head = usize::try_from(u32::from_be_bytes(*prefix))
                    .ok()
                    .filter(|head| *head <= body.len() - LENGTH_BYTES)
                    .ok_or(WireError::BinaryHeaderOverrun)?;
                let _ = body.split_to(LENGTH_BYTES);
                let header = body.split_to(head);
                Ok(Some(Frame::Binary {
                    header,
                    payload: body,
                }))
            }
            _ => Err(WireError::UnknownKind),
        }
    }
}

pub fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(String::from_utf16_lossy(string.units())),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

pub fn string(text: &str) -> Value {
    Value::String(JsonString::from(text))
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(integer) => integer.as_i64(),
        Value::Null
        | Value::Bool(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

fn field_text(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(text)
}

fn encode_object(object: &Object) -> Result<Vec<u8>, WireError> {
    let framed = encode_frame(object).map_err(|_| WireError::TooLarge)?;
    encode_message(framed.get(LENGTH_BYTES..).unwrap_or_default())
}

pub fn encode_request(id: i64, method: &str, params: Object) -> Result<Vec<u8>, WireError> {
    let mut request = Object::new();
    request.insert("type", string("request"));
    request.insert("id", Value::Integer(Integer::from(id)));
    request.insert("method", string(method));
    request.insert("params", Value::Object(params));
    encode_object(&request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloRefusal {
    NoValidHello,
    NoCommonVersion,
}

pub fn decode_object(body: &[u8]) -> Result<Object, WireError> {
    decode_payload(body).map_err(|_| WireError::NotAnObject)
}

pub fn decode_binary_header(header: &[u8]) -> Result<WireObject, WireError> {
    let text = std::str::from_utf8(header).map_err(|_| WireError::NotAnObject)?;
    Json::parse(text)
        .ok()
        .and_then(Json::into_object)
        .ok_or(WireError::NotAnObject)
}

pub fn negotiate_version(hello: &Object) -> Result<i64, HelloRefusal> {
    let offered = match hello.get("versions") {
        Some(Value::Array(offered))
            if field_text(hello, "type").as_deref() == Some("hello")
                && field_text(hello, "protocol").as_deref() == Some(PROTOCOL_NAME) =>
        {
            offered
        }
        Some(_) | None => return Err(HelloRefusal::NoValidHello),
    };
    offered
        .iter()
        .filter_map(integer)
        .filter(|version| SUPPORTED_VERSIONS.contains(version))
        .max()
        .ok_or(HelloRefusal::NoCommonVersion)
}

pub fn welcome(version: i64) -> Result<Vec<u8>, WireError> {
    let mut message = Object::new();
    message.insert("type", string("welcome"));
    message.insert("version", Value::Integer(Integer::from(version)));
    encode_object(&message)
}

pub fn refused() -> Result<Vec<u8>, WireError> {
    let mut message = Object::new();
    message.insert("type", string("refused"));
    message.insert(
        "versions",
        Value::Array(
            SUPPORTED_VERSIONS
                .iter()
                .map(|version| Value::Integer(Integer::from(*version)))
                .collect(),
        ),
    );
    encode_object(&message)
}

#[derive(Debug, Clone, PartialEq)]
pub enum FromExtension {
    Response {
        id: i64,
        outcome: Result<Json, ExtensionError>,
    },
    Event(FirefoxEvent),
    Ignored,
}

pub fn failure(error: &ExtensionError) -> Failure {
    match error {
        ExtensionError::NoTab => Failure::TabNotFound,
        ExtensionError::Timeout => Failure::DeadlineExpired,
        ExtensionError::NavigationFailed(_)
        | ExtensionError::InvalidUrl
        | ExtensionError::Stale
        | ExtensionError::TargetMoved
        | ExtensionError::FocusChanged { .. }
        | ExtensionError::FocusMoved
        | ExtensionError::DropdownClosed
        | ExtensionError::HighlightMoved
        | ExtensionError::TargetCovered { .. }
        | ExtensionError::ContentUnavailable
        | ExtensionError::DocumentGone
        | ExtensionError::Viewer
        | ExtensionError::UnsupportedCodec
        | ExtensionError::Unsupported
        | ExtensionError::Other(_) => Failure::Extension(error.clone()),
    }
}

pub fn decode_message(body: &[u8]) -> Result<FromExtension, WireError> {
    let text = std::str::from_utf8(body).map_err(|_| WireError::NotAnObject)?;
    let message = Json::parse(text)
        .map_err(|_| WireError::NotAnObject)?
        .into_object()
        .ok_or(WireError::NotAnObject)?;
    Ok(match Incoming::decode(message) {
        Incoming::Response { id, outcome } => {
            i64::try_from(id.get()).map_or(FromExtension::Ignored, |id| FromExtension::Response {
                id,
                outcome,
            })
        }
        Incoming::Event(Ok(event)) => FromExtension::Event(event),
        Incoming::Event(Err(_)) | Incoming::Ignored => FromExtension::Ignored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_across_reads_decode_whole() {
        let mut bytes = encode_message(br#"{"type":"event"}"#).unwrap();
        bytes.extend(encode_binary(br#"{"stream":7}"#, b"\x00\x01\x02").unwrap());
        let mut decoder = FrameDecoder::default();
        let mut frames = Vec::new();
        for byte in bytes {
            decoder.extend(&[byte]);
            while let Some(frame) = decoder.next_frame().unwrap() {
                frames.push(frame);
            }
        }
        assert_eq!(
            frames,
            [
                Frame::Message(Bytes::from_static(br#"{"type":"event"}"#)),
                Frame::Binary {
                    header: Bytes::from_static(br#"{"stream":7}"#),
                    payload: Bytes::from_static(b"\x00\x01\x02"),
                },
            ]
        );
    }

    #[test]
    fn an_oversized_or_unknown_frame_is_refused() {
        let mut decoder = FrameDecoder::default();
        decoder.extend(&[0x04, 0x00, 0x00, 0x01, 1]);
        assert_eq!(decoder.next_frame(), Err(WireError::TooLarge));
        let mut decoder = FrameDecoder::default();
        decoder.extend(&[0, 0, 0, 0, 3]);
        assert_eq!(decoder.next_frame(), Err(WireError::UnknownKind));
        let mut decoder = FrameDecoder::default();
        decoder.extend(&[0, 0, 0, 4, 2, 0, 0, 0, 9]);
        assert_eq!(decoder.next_frame(), Err(WireError::BinaryHeaderOverrun));
    }

    #[test]
    fn the_highest_common_version_is_chosen() {
        let negotiate = |hello: &[u8]| negotiate_version(&decode_object(hello).unwrap());
        assert_eq!(
            negotiate(br#"{"type":"hello","protocol":"betake-firefox","versions":[true,1,2]}"#),
            Ok(1)
        );
        assert_eq!(
            negotiate(br#"{"type":"hello","protocol":"betake-firefox","versions":[2]}"#),
            Err(HelloRefusal::NoCommonVersion)
        );
        assert_eq!(
            negotiate(br#"{"type":"hello","protocol":"other","versions":[1]}"#),
            Err(HelloRefusal::NoValidHello)
        );
    }

    #[test]
    fn a_lone_surrogate_from_a_page_becomes_the_replacement_character() {
        let decoded = decode_message(br#"{"type":"response","id":3,"result":"a\ud800b"}"#).unwrap();
        let FromExtension::Response { id, outcome } = decoded else {
            panic!("not a response");
        };
        assert_eq!(id, 3);
        assert_eq!(outcome.unwrap().as_str(), Some("a\u{fffd}b"));
    }

    #[test]
    fn deeply_nested_json_from_a_page_decodes_without_overflow() {
        let depth = 5_000;
        let payload = format!(
            r#"{{"type":"response","id":9,"result":{}"ok"{}}}"#,
            "[".repeat(depth),
            "]".repeat(depth),
        );
        let decoded = decode_message(payload.as_bytes()).unwrap();
        let FromExtension::Response { id, outcome } = decoded else {
            panic!("not a response");
        };
        assert_eq!(id, 9);
        let mut current = &outcome.unwrap();
        for _ in 0..depth {
            current = &current.as_array().unwrap()[0];
        }
        assert_eq!(current.as_str(), Some("ok"));
    }

    #[test]
    fn events_decode_through_the_firefox_wire_event_rules() {
        let opened = decode_message(
            br#"{"type":"event","name":"tab_opened","tab":"2","opener":"1","url":"https://a.test/","title":"a\ud800b"}"#,
        )
        .unwrap();
        assert_eq!(
            opened,
            FromExtension::Event(FirefoxEvent::TabOpened {
                tab: betake_firefox::wire::ids::TabHandle::new("2"),
                url: "https://a.test/".into(),
                title: "a\u{fffd}b".into(),
                opener: Some(betake_firefox::wire::ids::TabHandle::new("1")),
                jar: None,
            })
        );
        let loaded = decode_message(
            br#"{"type":"event","name":"page_load","tab":"1","url":"https://a.test/","status":200}"#,
        )
        .unwrap();
        assert_eq!(
            loaded,
            FromExtension::Event(FirefoxEvent::PageLoad {
                tab: betake_firefox::wire::ids::TabHandle::new("1"),
                url: "https://a.test/".into(),
                status: 200,
            })
        );
        for ignored in [
            &br#"{"type":"event","name":"page_load","tab":"1","url":"https://a.test/","status":200.0}"#[..],
            &br#"{"type":"event","name":"page_load","tab":"1","url":"https://a.test/","status":true}"#[..],
            &br#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"Mailto"}"#[..],
            &br#"{"type":"event","name":"data_request","tab":"1","request":5}"#[..],
            &br#"{"type":"event","name":"unknown","tab":"1"}"#[..],
        ] {
            assert_eq!(decode_message(ignored).unwrap(), FromExtension::Ignored);
        }
    }
}
