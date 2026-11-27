use super::frame::BinaryFrame;
use super::ids::StreamId;
use super::json::{Json, Number, Object};

const UNIT_FIELDS: [&str; 11] = [
    "type",
    "stream",
    "codec",
    "composite",
    "timestamp_us",
    "key",
    "width",
    "height",
    "profile",
    "source",
    "device_pixel_ratio",
];
const STILL_FIELDS: [&str; 9] = [
    "type",
    "stream",
    "codec",
    "composite",
    "x",
    "y",
    "width",
    "height",
    "device_pixel_ratio",
];
const RECTANGLE_FIELDS: [&str; 4] = ["x", "y", "width", "height"];
const PROFILE_CHARS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodedKind {
    Unit,
    Still,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamHeader {
    Jpeg {
        stream: StreamId,
        width: u64,
        height: u64,
    },
    Encoded {
        kind: EncodedKind,
        stream: StreamId,
        header: Object,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamFrame {
    Jpeg {
        stream: StreamId,
        width: u64,
        height: u64,
        payload: Vec<u8>,
    },
    Encoded {
        kind: EncodedKind,
        stream: StreamId,
        header: Object,
        payload: Vec<u8>,
    },
}

fn count(fields: &Object, key: &str, minimum: u64) -> Option<u64> {
    fields
        .get(key)
        .and_then(Json::as_u64)
        .filter(|count| *count >= minimum)
}

fn has_exactly(fields: &Object, names: &[&str]) -> bool {
    fields.len() == names.len() && names.iter().all(|name| fields.get(name).is_some())
}

fn is_rectangle(fields: &Object) -> bool {
    count(fields, "x", 0).is_some()
        && count(fields, "y", 0).is_some()
        && count(fields, "width", 1).is_some()
        && count(fields, "height", 1).is_some()
}

fn is_even_side(fields: &Object, key: &str) -> bool {
    count(fields, key, 2).is_some_and(|side| side % 2 == 0)
}

fn is_profile(text: &str) -> bool {
    text.len() == PROFILE_CHARS
        && text
            .bytes()
            .all(|letter| letter.is_ascii_digit() || (b'a'..=b'f').contains(&letter))
}

fn has_stream_fields(header: &Object, kind: &str, codec: &str) -> bool {
    header.text("type") == Some(kind)
        && header.text("codec") == Some(codec)
        && count(header, "composite", 0).is_some()
        && header
            .get("device_pixel_ratio")
            .and_then(Json::as_number)
            .is_some_and(Number::is_positive)
}

fn is_unit(header: &Object) -> bool {
    has_exactly(header, &UNIT_FIELDS)
        && has_stream_fields(header, "frame", "h264")
        && count(header, "timestamp_us", 0).is_some()
        && header.get("key").and_then(Json::as_bool).is_some()
        && is_even_side(header, "width")
        && is_even_side(header, "height")
        && header.text("profile").is_some_and(is_profile)
        && header
            .get("source")
            .and_then(Json::as_object)
            .is_some_and(|source| has_exactly(source, &RECTANGLE_FIELDS) && is_rectangle(source))
}

fn is_still(header: &Object) -> bool {
    has_exactly(header, &STILL_FIELDS)
        && has_stream_fields(header, "still", "png")
        && is_rectangle(header)
}

fn is_jpeg(header: &Object) -> bool {
    header.text("type") == Some("frame")
        && header
            .get("codec")
            .is_none_or(|codec| codec.as_str() == Some("jpeg"))
}

pub fn classify_header(header: Object, payload_len: usize) -> Option<StreamHeader> {
    if payload_len == 0 {
        return None;
    }
    let stream = count(&header, "stream", 1).and_then(StreamId::new)?;
    if is_jpeg(&header) {
        return Some(StreamHeader::Jpeg {
            stream,
            width: count(&header, "width", 1)?,
            height: count(&header, "height", 1)?,
        });
    }
    let kind = if is_unit(&header) {
        EncodedKind::Unit
    } else if is_still(&header) {
        EncodedKind::Still
    } else {
        return None;
    };
    Some(StreamHeader::Encoded {
        kind,
        stream,
        header,
    })
}

pub fn classify(frame: BinaryFrame) -> Option<StreamFrame> {
    let BinaryFrame { header, payload } = frame;
    match classify_header(header, payload.len())? {
        StreamHeader::Jpeg {
            stream,
            width,
            height,
        } => Some(StreamFrame::Jpeg {
            stream,
            width,
            height,
            payload,
        }),
        StreamHeader::Encoded {
            kind,
            stream,
            header,
        } => Some(StreamFrame::Encoded {
            kind,
            stream,
            header,
            payload,
        }),
    }
}
