use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::hpack::{HeaderField, HpackDecoder, Representation};
use super::repr::python_repr;
use super::tls::{ParseError, Reader, Record, ascii, big_endian};

pub const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
pub const H2_FRAME_HEADER: usize = 9;
pub const DATA: u8 = 0x0;
pub const HEADERS: u8 = 0x1;
pub const PRIORITY: u8 = 0x2;
pub const RST_STREAM: u8 = 0x3;
pub const SETTINGS: u8 = 0x4;
pub const PING: u8 = 0x6;
pub const GOAWAY: u8 = 0x7;
pub const WINDOW_UPDATE: u8 = 0x8;
pub const CONTINUATION: u8 = 0x9;
pub const PRIORITY_UPDATE: u8 = 0x10;
pub const END_STREAM: u8 = 0x1;
pub const ACK: u8 = 0x1;
pub const END_HEADERS: u8 = 0x4;
pub const PADDED: u8 = 0x8;
pub const PRIORITY_FLAG: u8 = 0x20;

pub fn frame_name(kind: u8) -> Option<&'static str> {
    match kind {
        0x0 => Some("DATA"),
        0x1 => Some("HEADERS"),
        0x2 => Some("PRIORITY"),
        0x3 => Some("RST_STREAM"),
        0x4 => Some("SETTINGS"),
        0x5 => Some("PUSH_PROMISE"),
        0x6 => Some("PING"),
        0x7 => Some("GOAWAY"),
        0x8 => Some("WINDOW_UPDATE"),
        0x9 => Some("CONTINUATION"),
        0x10 => Some("PRIORITY_UPDATE"),
        _ => None,
    }
}

pub fn setting_name(kind: u64) -> Option<&'static str> {
    match kind {
        0x1 => Some("HEADER_TABLE_SIZE"),
        0x2 => Some("ENABLE_PUSH"),
        0x3 => Some("MAX_CONCURRENT_STREAMS"),
        0x4 => Some("INITIAL_WINDOW_SIZE"),
        0x5 => Some("MAX_FRAME_SIZE"),
        0x6 => Some("MAX_HEADER_LIST_SIZE"),
        0x8 => Some("ENABLE_CONNECT_PROTOCOL"),
        0x9 => Some("NO_RFC7540_PRIORITIES"),
        _ => None,
    }
}

pub fn flag_name(kind: u8, bit: u8) -> Option<&'static str> {
    match (kind, bit) {
        (DATA | HEADERS, END_STREAM) => Some("END_STREAM"),
        (DATA | HEADERS, PADDED) => Some("PADDED"),
        (HEADERS | CONTINUATION, END_HEADERS) => Some("END_HEADERS"),
        (HEADERS, PRIORITY_FLAG) => Some("PRIORITY"),
        (SETTINGS | PING, ACK) => Some("ACK"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub flags: u8,
    pub stream: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn flag_names(&self) -> Vec<String> {
        (0..8)
            .map(|shift| 1_u8 << shift)
            .filter(|bit| self.flags & bit != 0)
            .map(|bit| {
                flag_name(self.kind, bit).map_or_else(|| format!("0x{bit:02x}"), str::to_owned)
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameBuffer {
    pub pending: Vec<u8>,
}

impl FrameBuffer {
    pub fn feed(&mut self, data: &[u8]) -> Vec<Frame> {
        self.pending.extend_from_slice(data);
        let mut frames = Vec::new();
        while self.pending.len() >= H2_FRAME_HEADER {
            let length =
                usize::try_from(big_endian(self.pending.get(..3).unwrap_or_default())).unwrap_or(0);
            let end = H2_FRAME_HEADER + length;
            if self.pending.len() < end {
                break;
            }
            let header = self.pending.get(..H2_FRAME_HEADER).unwrap_or_default();
            frames.push(Frame {
                kind: header.get(3).copied().unwrap_or(0),
                flags: header.get(4).copied().unwrap_or(0),
                stream: big_endian(header.get(5..9).unwrap_or_default()) & 0x7FFF_FFFF,
                payload: self
                    .pending
                    .get(H2_FRAME_HEADER..end)
                    .unwrap_or_default()
                    .to_vec(),
            });
            self.pending.drain(..end);
        }
        frames
    }
}

fn be_bytes(value: u64, size: usize) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    bytes.get(8 - size..).unwrap_or_default().to_vec()
}

pub fn frame(kind: u8, flags: u8, stream: u64, payload: &[u8]) -> Vec<u8> {
    let mut encoded = be_bytes(u64::try_from(payload.len()).unwrap_or(0), 3);
    encoded.extend([kind, flags]);
    encoded.extend(be_bytes(stream, 4));
    encoded.extend_from_slice(payload);
    encoded
}

pub fn settings_payload(settings: &[(u64, u64)]) -> Vec<u8> {
    settings
        .iter()
        .flat_map(|(kind, value)| {
            let mut entry = be_bytes(*kind, 2);
            entry.extend(be_bytes(*value, 4));
            entry
        })
        .collect()
}

fn unpadded(frame: &Frame) -> Result<Reader<'_>, ParseError> {
    let mut reader = Reader::new(&frame.payload);
    if frame.flags & PADDED != 0 {
        let padding = i64::try_from(reader.uint(1)?).unwrap_or(0);
        let kept = i64::try_from(reader.remaining()).unwrap_or(0) - padding;
        return Ok(Reader::new(reader.take_signed(kept)?));
    }
    Ok(reader)
}

pub fn priority_fields(reader: &mut Reader<'_>) -> Result<Record, ParseError> {
    let dependency = reader.uint(4)?;
    Ok(json!({
        "exclusive": dependency >> 31 != 0,
        "depends_on": dependency & 0x7FFF_FFFF,
        "weight": reader.uint(1)? + 1,
    }))
}

fn insert(record: &mut Map<String, Value>, fields: Record) {
    if let Value::Object(fields) = fields {
        record.extend(fields);
    }
}

pub fn control_frame_record(
    frame: &Frame,
    label: &dyn Fn(u64) -> Value,
) -> Result<Record, ParseError> {
    let name =
        frame_name(frame.kind).map_or_else(|| format!("0x{:02x}", frame.kind), str::to_owned);
    let mut record = Map::new();
    record.insert("type".into(), Value::from(name));
    record.insert("flags".into(), Value::from(frame.flag_names()));
    let mut reader = Reader::new(&frame.payload);
    match frame.kind {
        SETTINGS => {
            let mut settings = Vec::new();
            for _ in 0..reader.remaining() / 6 {
                let kind = reader.uint(2)?;
                let value = reader.uint(4)?;
                let name = setting_name(kind).map_or_else(|| format!("0x{kind:x}"), str::to_owned);
                settings.push(json!([name, value]));
            }
            record.insert("settings".into(), Value::Array(settings));
        }
        WINDOW_UPDATE => {
            record.insert("stream".into(), label(frame.stream));
            record.insert(
                "increment".into(),
                Value::from(reader.uint(4)? & 0x7FFF_FFFF),
            );
        }
        PRIORITY => {
            record.insert("stream".into(), label(frame.stream));
            insert(&mut record, priority_fields(&mut reader)?);
        }
        PRIORITY_UPDATE => {
            record.insert("stream".into(), label(reader.uint(4)? & 0x7FFF_FFFF));
            record.insert("priority".into(), Value::from(ascii(reader.rest()?)?));
        }
        RST_STREAM => {
            record.insert("stream".into(), label(frame.stream));
            record.insert("error".into(), Value::from(reader.uint(4)?));
        }
        GOAWAY => {
            reader.uint(4)?;
            record.insert("error".into(), Value::from(reader.uint(4)?));
        }
        PING => {
            record.insert("length".into(), Value::from(frame.payload.len()));
        }
        _ => {
            record.insert("stream".into(), label(frame.stream));
            record.insert("length".into(), Value::from(frame.payload.len()));
        }
    }
    Ok(Value::Object(record))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderBlock {
    pub stream: u64,
    pub flags: Vec<String>,
    pub priority: Option<Record>,
    pub fields: Vec<HeaderField>,
}

impl HeaderBlock {
    pub fn pseudo(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|header| header.name == name)
            .map(|header| header.value.as_str())
    }

    pub fn path(&self) -> Option<&str> {
        self.pseudo(":path").filter(|path| !path.is_empty())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Http2Connection {
    pub decoder: HpackDecoder,
    pub frames: Vec<Frame>,
    pub blocks: Vec<HeaderBlock>,
    pub pending: Option<(Frame, Option<Record>, Vec<u8>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamLabel {
    Path(String),
    Stream(u64),
}

impl Http2Connection {
    pub fn receive(&mut self, frame: Frame) -> Result<Option<HeaderBlock>, ParseError> {
        self.frames.push(frame.clone());
        if frame.kind == HEADERS {
            let mut reader = unpadded(&frame)?;
            let priority = if frame.flags & PRIORITY_FLAG != 0 {
                Some(priority_fields(&mut reader)?)
            } else {
                None
            };
            let rest = reader.rest()?.to_vec();
            self.pending = Some((frame.clone(), priority, rest));
        } else if frame.kind == CONTINUATION
            && let Some((_, _, block)) = self.pending.as_mut()
        {
            block.extend_from_slice(&frame.payload);
        } else {
            return Ok(None);
        }
        if frame.flags & END_HEADERS == 0 {
            return Ok(None);
        }
        let Some((opened, priority, block)) = self.pending.take() else {
            return Ok(None);
        };
        let decoded = HeaderBlock {
            stream: opened.stream,
            flags: opened.flag_names(),
            priority,
            fields: self.decoder.decode(&block)?,
        };
        self.blocks.push(decoded.clone());
        Ok(Some(decoded))
    }

    pub fn path_of(&self, stream: u64) -> StreamLabel {
        for block in &self.blocks {
            if block.stream == stream {
                return block.path().map_or(StreamLabel::Stream(stream), |path| {
                    StreamLabel::Path(path.to_owned())
                });
            }
        }
        StreamLabel::Stream(stream)
    }
}

pub type Replacements = [(String, String)];

pub fn replaced(value: &str, replacements: &Replacements) -> String {
    let mut value = value.to_owned();
    for (old, new) in replacements {
        value = value.replace(old.as_str(), new);
    }
    value
}

pub fn http2_record(
    connection: &Http2Connection,
    replacements: &Replacements,
) -> Result<Record, ParseError> {
    let label = |stream: u64| match connection.path_of(stream) {
        StreamLabel::Path(path) => Value::from(replaced(&path, replacements)),
        StreamLabel::Stream(stream) => Value::from(stream),
    };
    let mut opening = Vec::new();
    let mut later = Vec::new();
    let mut started = false;
    for received in &connection.frames {
        if [HEADERS, CONTINUATION].contains(&received.kind) {
            started = true;
            continue;
        }
        if received.kind == DATA
            || ([SETTINGS, PING].contains(&received.kind) && received.flags & ACK != 0)
        {
            continue;
        }
        let record = control_frame_record(received, &label)?;
        if started {
            later.push(record);
        } else {
            opening.push(record);
        }
    }
    let mut requests = Map::new();
    for block in &connection.blocks {
        let path = replaced(block.path().unwrap_or_default(), replacements);
        let never_indexed: BTreeSet<&str> = block
            .fields
            .iter()
            .filter(|header| header.representation == Representation::NeverIndexed)
            .map(|header| header.name.as_str())
            .collect();
        requests.insert(
            path,
            json!({
                "flags": block.flags,
                "priority": block.priority.clone().unwrap_or(Value::Null),
                "headers": block
                    .fields
                    .iter()
                    .map(|header| json!([header.name, replaced(&header.value, replacements)]))
                    .collect::<Vec<_>>(),
                "never_indexed": never_indexed.into_iter().collect::<Vec<_>>(),
            }),
        );
    }
    later.sort_by_cached_key(sorted_items_repr);
    Ok(json!({
        "opening": opening,
        "requests": Value::Object(requests),
        "later": later,
        "table_size_updates": connection.decoder.size_updates,
    }))
}

fn sorted_items_repr(record: &Value) -> String {
    let items: Vec<String> = match record {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                format!(
                    "({}, {})",
                    python_repr(&Value::from(key.as_str())),
                    python_repr(value)
                )
            })
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Vec::new()
        }
    };
    format!("[{}]", items.join(", "))
}
