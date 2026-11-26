use std::collections::{HashMap, VecDeque};

use crate::crash::Crash;
use crate::pydate::{Date, MAX_OFFSET, local_micros};
use crate::pyjson::PyStr;
use crate::pynum::{PyInt, parse_float, parse_int};
use parser::{Event, Parser};

mod parser;
mod scanner;

pub const MAX_NESTING: usize = 488;
const PYTHON_FRAMES: usize = 988;
const ROOT_OBJECT_FRAME: usize = 1;
const PAIRS_OBJECT_FRAME: usize = 2;
const SEQUENCE_OBJECT_FRAME: usize = 3;
const MAPPING_OBJECT_FRAME: usize = 4;
const FLATTEN_FRAME: usize = 3;

const NULL: &str = "tag:yaml.org,2002:null";
const BOOL: &str = "tag:yaml.org,2002:bool";
const INT: &str = "tag:yaml.org,2002:int";
const FLOAT: &str = "tag:yaml.org,2002:float";
const BINARY: &str = "tag:yaml.org,2002:binary";
const TIMESTAMP: &str = "tag:yaml.org,2002:timestamp";
const OMAP: &str = "tag:yaml.org,2002:omap";
const PAIRS: &str = "tag:yaml.org,2002:pairs";
const SET: &str = "tag:yaml.org,2002:set";
const STR: &str = "tag:yaml.org,2002:str";
const SEQ: &str = "tag:yaml.org,2002:seq";
const MAP: &str = "tag:yaml.org,2002:map";
const MERGE: &str = "tag:yaml.org,2002:merge";
const VALUE: &str = "tag:yaml.org,2002:value";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum YamlError {
    #[error("the document is not YAML that PyYAML reads")]
    Refused,
    #[error("{0}")]
    Crash(Crash),
}

impl From<Crash> for YamlError {
    fn from(crash: Crash) -> Self {
        Self::Crash(crash)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct PyText(Vec<u32>);

impl PyText {
    fn push(&mut self, character: char) {
        self.0.push(u32::from(character));
    }

    fn push_str(&mut self, text: &str) {
        self.0.extend(text.chars().map(u32::from));
    }

    fn push_point(&mut self, point: u32) -> Result<(), Crash> {
        if point > u32::from(char::MAX) {
            return Err(Crash::ValueError);
        }
        self.0.push(point);
        Ok(())
    }

    fn is(&self, text: &str) -> bool {
        self.0.iter().copied().eq(text.chars().map(u32::from))
    }

    pub fn to_text(&self) -> Option<String> {
        self.0.iter().map(|&point| char::from_u32(point)).collect()
    }

    pub fn to_text_replacing_surrogates(&self) -> String {
        self.0
            .iter()
            .map(|&point| char::from_u32(point).unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    }

    pub fn to_pystr(&self) -> PyStr {
        let mut units = Vec::with_capacity(self.0.len());
        for &point in &self.0 {
            match char::from_u32(point) {
                Some(character) => {
                    let mut buffer = [0; 2];
                    units.extend_from_slice(character.encode_utf16(&mut buffer));
                }
                None => units.extend(u16::try_from(point)),
            }
        }
        PyStr::from_units(units)
    }
}

impl From<&str> for PyText {
    fn from(text: &str) -> Self {
        Self(text.chars().map(u32::from).collect())
    }
}

impl Extend<char> for PyText {
    fn extend<I: IntoIterator<Item = char>>(&mut self, characters: I) {
        self.0.extend(characters.into_iter().map(u32::from));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct NodeId(usize);

#[derive(Debug, Clone)]
enum Body {
    Scalar(PyText),
    Sequence(Vec<NodeId>),
    Mapping(Vec<(NodeId, NodeId)>),
}

#[derive(Debug, Clone)]
struct Node {
    tag: String,
    body: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueId(usize);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(PyInt),
    Float(f64),
    Str(PyText),
    Bytes(Vec<u8>),
    Date(Date),
    DateTime { local: i64, offset: Option<i64> },
    List(Vec<ValueId>),
    Dict(Vec<(ValueId, ValueId)>),
    Set(Vec<ValueId>),
    Tuple(ValueId, ValueId),
}

#[derive(Debug, Default)]
pub struct Document {
    values: Vec<Value>,
    root: Option<ValueId>,
}

impl Document {
    pub fn root(&self) -> Option<ValueId> {
        self.root
    }

    pub fn value(&self, id: ValueId) -> &Value {
        self.values.get(id.0).unwrap_or(&Value::Null)
    }

    pub fn get(&self, dict: ValueId, key: &str) -> Option<ValueId> {
        match self.value(dict) {
            Value::Dict(pairs) => pairs.iter().find_map(|&(name, value)| {
                matches!(self.value(name), Value::Str(text) if text.is(key)).then_some(value)
            }),
            Value::Null
            | Value::Bool(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Str(_)
            | Value::Bytes(_)
            | Value::Date(_)
            | Value::DateTime { .. }
            | Value::List(_)
            | Value::Set(_)
            | Value::Tuple(..) => None,
        }
    }

    fn same_key(&self, left: ValueId, right: ValueId) -> bool {
        if left == right {
            return true;
        }
        let number = |value: &Value| match value {
            Value::Bool(flag) => Some(Err(PyInt::from_u64(u64::from(*flag)))),
            Value::Int(number) => Some(Err(number.clone())),
            Value::Float(number) => Some(Ok(*number)),
            Value::Null
            | Value::Str(_)
            | Value::Bytes(_)
            | Value::Date(_)
            | Value::DateTime { .. }
            | Value::List(_)
            | Value::Dict(_)
            | Value::Set(_)
            | Value::Tuple(..) => None,
        };
        let (first, second) = (self.value(left), self.value(right));
        if let (Some(one), Some(other)) = (number(first), number(second)) {
            return match (one, other) {
                (Ok(one), Ok(other)) => one == other,
                (Err(one), Err(other)) => one == other,
                (Ok(float), Err(int)) | (Err(int), Ok(float)) => int.equals_float(float),
            };
        }
        match (first, second) {
            (Value::Null, Value::Null) => true,
            (Value::Str(one), Value::Str(other)) => one == other,
            (Value::Bytes(one), Value::Bytes(other)) => one == other,
            (Value::Date(one), Value::Date(other)) => one == other,
            (
                Value::DateTime {
                    local: one,
                    offset: None,
                },
                Value::DateTime {
                    local: other,
                    offset: None,
                },
            ) => one == other,
            (
                Value::DateTime {
                    local: one,
                    offset: Some(one_offset),
                },
                Value::DateTime {
                    local: other,
                    offset: Some(other_offset),
                },
            ) => one - one_offset == other - other_offset,
            _ => false,
        }
    }

    fn push(&mut self, value: Value) -> ValueId {
        self.values.push(value);
        ValueId(self.values.len() - 1)
    }

    fn set(&mut self, id: ValueId, value: Value) {
        if let Some(slot) = self.values.get_mut(id.0) {
            *slot = value;
        }
    }
}

const fn printable(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r' | ' '..='~' | '\u{85}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

fn dollar(value: &str) -> &str {
    value.strip_suffix('\n').unwrap_or(value)
}

fn digits(text: &[u8], allowed: impl Fn(u8) -> bool) -> usize {
    text.iter().take_while(|&&byte| allowed(byte)).count()
}

fn sexagesimal_tail(text: &[u8]) -> Option<usize> {
    let mut index = 0;
    let mut groups = 0;
    while text.get(index) == Some(&b':') {
        let run = digits(text.get(index + 1..).unwrap_or(&[]), |byte| {
            byte.is_ascii_digit()
        });
        let first = text.get(index + 1).copied().unwrap_or(b'0');
        if run == 0 || run > 2 || (run == 2 && first > b'5') {
            return None;
        }
        index += 1 + run;
        groups += 1;
    }
    (groups > 0).then_some(index)
}

fn strip_sign(text: &[u8]) -> &[u8] {
    match text.first() {
        Some(b'-' | b'+') => text.get(1..).unwrap_or(&[]),
        _ => text,
    }
}

fn exponent_tail(text: &[u8]) -> Option<usize> {
    if !matches!(text.first(), Some(b'e' | b'E')) {
        return Some(0);
    }
    if !matches!(text.get(1), Some(b'-' | b'+')) {
        return None;
    }
    let run = digits(text.get(2..).unwrap_or(&[]), |byte| byte.is_ascii_digit());
    (run > 0).then_some(2 + run)
}

fn is_float(value: &str) -> bool {
    let text = dollar(value).as_bytes();
    let unsigned = strip_sign(text);
    if matches!(unsigned, b".inf" | b".Inf" | b".INF")
        || matches!(text, b".nan" | b".NaN" | b".NAN")
    {
        return true;
    }
    let digit_or_underscore = |byte: u8| byte.is_ascii_digit() || byte == b'_';
    if let Some(rest) = text.strip_prefix(b".")
        && rest.first().is_some_and(u8::is_ascii_digit)
    {
        let run = digits(rest, digit_or_underscore);
        return exponent_tail(rest.get(run..).unwrap_or(&[])) == Some(rest.len() - run)
            && exponent_tail(rest.get(run..).unwrap_or(&[])).is_some();
    }
    if !unsigned.first().is_some_and(u8::is_ascii_digit) {
        return false;
    }
    let run = digits(unsigned, digit_or_underscore);
    let rest = unsigned.get(run..).unwrap_or(&[]);
    if let Some(after_dot) = rest.strip_prefix(b".") {
        let fraction = digits(after_dot, digit_or_underscore);
        let tail = after_dot.get(fraction..).unwrap_or(&[]);
        if exponent_tail(tail).is_some_and(|length| length == tail.len()) {
            return true;
        }
    }
    if let Some(length) = sexagesimal_tail(rest)
        && let Some(after_dot) = rest.get(length..).and_then(|tail| tail.strip_prefix(b"."))
    {
        return digits(after_dot, digit_or_underscore) == after_dot.len();
    }
    false
}

fn is_int(value: &str) -> bool {
    let unsigned = strip_sign(dollar(value).as_bytes());
    let all = |text: &[u8], allowed: fn(u8) -> bool| {
        !text.is_empty() && text.iter().all(|&byte| allowed(byte))
    };
    if let Some(rest) = unsigned.strip_prefix(b"0b") {
        return all(rest, |byte| matches!(byte, b'0' | b'1' | b'_'));
    }
    if let Some(rest) = unsigned.strip_prefix(b"0x") {
        return all(rest, |byte| byte.is_ascii_hexdigit() || byte == b'_');
    }
    if unsigned == b"0" {
        return true;
    }
    if let Some(rest) = unsigned.strip_prefix(b"0") {
        return all(rest, |byte| matches!(byte, b'0'..=b'7' | b'_'));
    }
    if !unsigned
        .first()
        .is_some_and(|byte| matches!(byte, b'1'..=b'9'))
    {
        return false;
    }
    let run = digits(unsigned, |byte| byte.is_ascii_digit() || byte == b'_');
    let rest = unsigned.get(run..).unwrap_or(&[]);
    rest.is_empty() || sexagesimal_tail(rest) == Some(rest.len())
}

struct TimestampParts {
    year: i64,
    month: i64,
    day: i64,
    clock: Option<Clock>,
}

struct Clock {
    hour: i64,
    minute: i64,
    second: i64,
    fraction: Option<String>,
    zone: Option<Zone>,
}

enum Zone {
    Utc,
    Offset {
        negative: bool,
        hours: i64,
        minutes: i64,
    },
}

fn number(text: &[u8]) -> i64 {
    text.iter()
        .fold(0, |total, &byte| total * 10 + i64::from(byte - b'0'))
}

fn timestamp_parts(value: &str, strict_date: bool) -> Option<TimestampParts> {
    let text = dollar(value).as_bytes();
    let digit = |byte: u8| byte.is_ascii_digit();
    if digits(text, digit) < 4 || text.get(4) != Some(&b'-') {
        return None;
    }
    let year = number(text.get(..4)?);
    let mut index = 5;
    let month_run = digits(text.get(index..)?, digit).min(2);
    if month_run == 0 || text.get(index + month_run) != Some(&b'-') {
        return None;
    }
    let month = number(text.get(index..index + month_run)?);
    index += month_run + 1;
    let day_run = digits(text.get(index..)?, digit).min(2);
    if day_run == 0 {
        return None;
    }
    let day = number(text.get(index..index + day_run)?);
    index += day_run;
    if index == text.len() {
        if strict_date && (month_run != 2 || day_run != 2) {
            return None;
        }
        return Some(TimestampParts {
            year,
            month,
            day,
            clock: None,
        });
    }
    match text.get(index) {
        Some(b'T' | b't') => index += 1,
        Some(b' ' | b'\t') => {
            index += digits(text.get(index..)?, |byte| matches!(byte, b' ' | b'\t'))
        }
        _ => return None,
    }
    let hour_run = digits(text.get(index..)?, digit).min(2);
    if hour_run == 0 || text.get(index + hour_run) != Some(&b':') {
        return None;
    }
    let hour = number(text.get(index..index + hour_run)?);
    index += hour_run + 1;
    if digits(text.get(index..)?, digit) < 2 || text.get(index + 2) != Some(&b':') {
        return None;
    }
    let minute = number(text.get(index..index + 2)?);
    index += 3;
    if digits(text.get(index..)?, digit) < 2 {
        return None;
    }
    let second = number(text.get(index..index + 2)?);
    index += 2;
    let mut fraction = None;
    if text.get(index) == Some(&b'.') {
        let run = digits(text.get(index + 1..)?, digit);
        fraction =
            Some(String::from_utf8_lossy(text.get(index + 1..index + 1 + run)?).into_owned());
        index += 1 + run;
    }
    let mut zone = None;
    if index < text.len() {
        index += digits(text.get(index..)?, |byte| matches!(byte, b' ' | b'\t'));
        match text.get(index) {
            Some(b'Z') => {
                zone = Some(Zone::Utc);
                index += 1;
            }
            Some(&sign @ (b'-' | b'+')) => {
                index += 1;
                let run = digits(text.get(index..)?, digit).min(2);
                if run == 0 {
                    return None;
                }
                let hours = number(text.get(index..index + run)?);
                index += run;
                let mut minutes = 0;
                if text.get(index) == Some(&b':') {
                    if digits(text.get(index + 1..)?, digit) < 2 {
                        return None;
                    }
                    minutes = number(text.get(index + 1..index + 3)?);
                    index += 3;
                }
                zone = Some(Zone::Offset {
                    negative: sign == b'-',
                    hours,
                    minutes,
                });
            }
            _ => return None,
        }
    }
    (index == text.len()).then_some(TimestampParts {
        year,
        month,
        day,
        clock: Some(Clock {
            hour,
            minute,
            second,
            fraction,
            zone,
        }),
    })
}

fn is_timestamp(value: &str) -> bool {
    timestamp_parts(value, true).is_some()
}

fn resolve_scalar(value: &str) -> &'static str {
    const BOOLS: [&str; 18] = [
        "yes", "Yes", "YES", "no", "No", "NO", "true", "True", "TRUE", "false", "False", "FALSE",
        "on", "On", "ON", "off", "Off", "OFF",
    ];
    let bare = dollar(value);
    if BOOLS.contains(&bare) {
        BOOL
    } else if is_float(value) {
        FLOAT
    } else if is_int(value) {
        INT
    } else if bare == "<<" {
        MERGE
    } else if matches!(bare, "~" | "null" | "Null" | "NULL") || value.is_empty() {
        NULL
    } else if is_timestamp(value) {
        TIMESTAMP
    } else if bare == "=" {
        VALUE
    } else {
        STR
    }
}

struct Composer {
    nodes: Vec<Node>,
    anchors: HashMap<String, NodeId>,
    parser: Parser,
}

enum Open {
    Sequence(Vec<NodeId>, usize),
    Mapping(Vec<NodeId>, usize),
}

impl Composer {
    fn next(&mut self) -> Result<Event, YamlError> {
        self.parser.get_event()?.ok_or(YamlError::Refused)
    }

    fn at_stream_end(&mut self) -> Result<bool, YamlError> {
        Ok(matches!(self.parser.peek_event()?, Some(Event::StreamEnd)))
    }

    fn add(&mut self, node: Node) -> NodeId {
        self.nodes.push(node);
        NodeId(self.nodes.len() - 1)
    }

    fn register(&mut self, anchor: Option<String>, node: NodeId) -> Result<(), YamlError> {
        let Some(name) = anchor else {
            return Ok(());
        };
        if self.anchors.insert(name, node).is_some() {
            return Err(YamlError::Refused);
        }
        Ok(())
    }

    fn document(&mut self) -> Result<Option<NodeId>, YamlError> {
        self.next()?;
        let mut root = None;
        if !self.at_stream_end()? {
            self.next()?;
            root = Some(self.node()?);
            self.next()?;
        }
        if !self.at_stream_end()? {
            return Err(YamlError::Refused);
        }
        self.next()?;
        Ok(root)
    }

    fn node(&mut self) -> Result<NodeId, YamlError> {
        let mut stack: Vec<Open> = Vec::new();
        loop {
            let finished = match self.next()? {
                Event::Alias(name) => *self.anchors.get(&name).ok_or(YamlError::Refused)?,
                Event::Scalar {
                    anchor,
                    tag,
                    implicit,
                    value,
                } => {
                    let resolved = match tag {
                        Some(tag) if tag != "!" => tag,
                        Some(_) | None if implicit => value
                            .to_text()
                            .map_or(STR, |text| resolve_scalar(&text))
                            .to_owned(),
                        Some(_) | None => STR.to_owned(),
                    };
                    let node = self.add(Node {
                        tag: resolved,
                        body: Body::Scalar(value),
                    });
                    self.register(anchor, node)?;
                    node
                }
                event @ (Event::SequenceStart { .. } | Event::MappingStart { .. }) => {
                    if stack.len() >= MAX_NESTING {
                        return Err(Crash::RecursionError.into());
                    }
                    let (sequence, anchor, tag) = match event {
                        Event::SequenceStart { anchor, tag } => (true, anchor, tag),
                        Event::MappingStart { anchor, tag } => (false, anchor, tag),
                        Event::StreamStart
                        | Event::StreamEnd
                        | Event::DocumentStart
                        | Event::DocumentEnd
                        | Event::Alias(_)
                        | Event::Scalar { .. }
                        | Event::SequenceEnd
                        | Event::MappingEnd => return Err(YamlError::Refused),
                    };
                    let default = if sequence { SEQ } else { MAP };
                    let tag = match tag {
                        Some(tag) if tag != "!" => tag,
                        Some(_) | None => default.to_owned(),
                    };
                    let node = self.add(Node {
                        tag,
                        body: if sequence {
                            Body::Sequence(Vec::new())
                        } else {
                            Body::Mapping(Vec::new())
                        },
                    });
                    self.register(anchor, node)?;
                    stack.push(if sequence {
                        Open::Sequence(Vec::new(), node.0)
                    } else {
                        Open::Mapping(Vec::new(), node.0)
                    });
                    continue;
                }
                Event::SequenceEnd | Event::MappingEnd => {
                    let open = stack.pop().ok_or(YamlError::Refused)?;
                    let (index, body) = match open {
                        Open::Sequence(items, index) => (index, Body::Sequence(items)),
                        Open::Mapping(items, index) => {
                            if items.len() % 2 != 0 {
                                return Err(YamlError::Refused);
                            }
                            let pairs = items
                                .chunks_exact(2)
                                .filter_map(|pair| match pair {
                                    [key, value] => Some((*key, *value)),
                                    _ => None,
                                })
                                .collect();
                            (index, Body::Mapping(pairs))
                        }
                    };
                    if let Some(node) = self.nodes.get_mut(index) {
                        node.body = body;
                    }
                    NodeId(index)
                }
                Event::StreamStart
                | Event::StreamEnd
                | Event::DocumentStart
                | Event::DocumentEnd => return Err(YamlError::Refused),
            };
            match stack.last_mut() {
                None => return Ok(finished),
                Some(Open::Sequence(items, _) | Open::Mapping(items, _)) => items.push(finished),
            }
        }
    }
}

struct Constructor {
    nodes: Vec<Node>,
    document: Document,
    constructed: HashMap<NodeId, ValueId>,
    pending: VecDeque<(NodeId, ValueId)>,
    nan: Option<ValueId>,
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut position = 0;
    let mut pads = 0;
    let mut left = 0_u8;
    for byte in text.bytes() {
        if byte == b'=' {
            if position >= 2 {
                pads += 1;
                if position + pads >= 4 {
                    return Some(output);
                }
            }
            continue;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        pads = 0;
        match position {
            0 => {
                left = value;
                position = 1;
            }
            1 => {
                output.push((left << 2) | (value >> 4));
                left = value & 0x0f;
                position = 2;
            }
            2 => {
                output.push((left << 4) | (value >> 2));
                left = value & 0x03;
                position = 3;
            }
            _ => {
                output.push((left << 6) | value);
                left = 0;
                position = 0;
            }
        }
    }
    (position == 0).then_some(output)
}

fn refusal(frame: usize) -> YamlError {
    if frame > PYTHON_FRAMES {
        Crash::RecursionError.into()
    } else {
        YamlError::Refused
    }
}

impl Constructor {
    fn node(&self, id: NodeId) -> &Node {
        self.nodes
            .get(id.0)
            .unwrap_or_else(|| unreachable!("composed nodes are in range"))
    }

    fn pairs(&self, id: NodeId) -> Vec<(NodeId, NodeId)> {
        match &self.node(id).body {
            Body::Mapping(pairs) => pairs.clone(),
            Body::Scalar(_) | Body::Sequence(_) => Vec::new(),
        }
    }

    fn set_pairs(&mut self, id: NodeId, pairs: Vec<(NodeId, NodeId)>) {
        if let Some(Node {
            body: Body::Mapping(current),
            ..
        }) = self.nodes.get_mut(id.0)
        {
            *current = pairs;
        }
    }

    fn scalar_text(&self, id: NodeId, frame: usize) -> Result<String, YamlError> {
        Ok(self.scalar(id, frame)?.to_text_replacing_surrogates())
    }

    fn scalar(&self, id: NodeId, frame: usize) -> Result<PyText, YamlError> {
        if frame > PYTHON_FRAMES {
            return Err(Crash::RecursionError.into());
        }
        if let Body::Mapping(pairs) = &self.node(id).body {
            for &(key, value) in pairs {
                if self.node(key).tag == VALUE {
                    return self.scalar(value, frame + 1);
                }
            }
        }
        match &self.node(id).body {
            Body::Scalar(_) if frame + 1 > PYTHON_FRAMES => Err(Crash::RecursionError.into()),
            Body::Scalar(value) => Ok(value.clone()),
            Body::Mapping(_) | Body::Sequence(_) => Err(refusal(frame + 2)),
        }
    }

    fn object(&mut self, id: NodeId, frame: usize) -> Result<ValueId, YamlError> {
        if let Some(&value) = self.constructed.get(&id) {
            return Ok(value);
        }
        let scalar_frame = frame + 2;
        let tag = self.node(id).tag.clone();
        let value = match tag.as_str() {
            NULL => {
                self.scalar(id, scalar_frame)?;
                self.document.push(Value::Null)
            }
            BOOL => {
                let text = self.scalar_text(id, scalar_frame)?.to_lowercase();
                let flag = match text.as_str() {
                    "yes" | "true" | "on" => true,
                    "no" | "false" | "off" => false,
                    _ => return Err(Crash::KeyError.into()),
                };
                self.document.push(Value::Bool(flag))
            }
            INT => {
                let value = Value::Int(construct_int(&self.scalar_text(id, scalar_frame)?)?);
                self.document.push(value)
            }
            FLOAT => match construct_float(&self.scalar_text(id, scalar_frame)?)? {
                Some(number) => self.document.push(Value::Float(number)),
                None => match self.nan {
                    Some(shared) => shared,
                    None => {
                        let shared = self.document.push(Value::Float(f64::NAN));
                        self.nan = Some(shared);
                        shared
                    }
                },
            },
            BINARY => {
                let text = self.scalar_text(id, scalar_frame)?;
                if !text.is_ascii() {
                    return Err(YamlError::Refused);
                }
                let bytes = base64_decode(&text).ok_or(YamlError::Refused)?;
                self.document.push(Value::Bytes(bytes))
            }
            TIMESTAMP => {
                self.scalar(id, scalar_frame)?;
                let Body::Scalar(text) = &self.node(id).body else {
                    return Err(Crash::TypeError.into());
                };
                let value = construct_timestamp(&text.to_text_replacing_surrogates())?;
                self.document.push(value)
            }
            STR => {
                let value = Value::Str(self.scalar(id, scalar_frame)?);
                self.document.push(value)
            }
            SEQ | OMAP | PAIRS => {
                let value = self.document.push(Value::List(Vec::new()));
                self.pending.push_back((id, value));
                value
            }
            MAP => {
                let value = self.document.push(Value::Dict(Vec::new()));
                self.pending.push_back((id, value));
                value
            }
            SET => {
                let value = self.document.push(Value::Set(Vec::new()));
                self.pending.push_back((id, value));
                value
            }
            _ => return Err(YamlError::Refused),
        };
        self.constructed.insert(id, value);
        Ok(value)
    }

    fn flatten(&mut self, id: NodeId, frame: usize) -> Result<(), YamlError> {
        if frame > PYTHON_FRAMES {
            return Err(Crash::RecursionError.into());
        }
        let mut merge = Vec::new();
        let mut index = 0;
        loop {
            let pairs = self.pairs(id);
            let Some(&(key, value)) = pairs.get(index) else {
                break;
            };
            let key_tag = self.node(key).tag.clone();
            if key_tag == MERGE {
                let mut remaining = pairs;
                remaining.remove(index);
                self.set_pairs(id, remaining);
                match self.node(value).body.clone() {
                    Body::Mapping(_) => {
                        self.flatten(value, frame + 1)?;
                        merge.extend(self.pairs(value));
                    }
                    Body::Sequence(children) => {
                        let mut submerge = Vec::new();
                        for child in children {
                            if !matches!(self.node(child).body, Body::Mapping(_)) {
                                return Err(refusal(frame + 1));
                            }
                            self.flatten(child, frame + 1)?;
                            submerge.push(self.pairs(child));
                        }
                        for pairs in submerge.into_iter().rev() {
                            merge.extend(pairs);
                        }
                    }
                    Body::Scalar(_) => return Err(refusal(frame + 1)),
                }
            } else {
                if key_tag == VALUE
                    && let Some(node) = self.nodes.get_mut(key.0)
                {
                    STR.clone_into(&mut node.tag);
                }
                index += 1;
            }
        }
        if !merge.is_empty() {
            merge.extend(self.pairs(id));
            self.set_pairs(id, merge);
        }
        Ok(())
    }

    fn mapping(&mut self, id: NodeId) -> Result<Vec<(ValueId, ValueId)>, YamlError> {
        if !matches!(self.node(id).body, Body::Mapping(_)) {
            return Err(YamlError::Refused);
        }
        self.flatten(id, FLATTEN_FRAME)?;
        let mut mapping: Vec<(ValueId, ValueId)> = Vec::new();
        for (key_node, value_node) in self.pairs(id) {
            let key = self.object(key_node, MAPPING_OBJECT_FRAME)?;
            if matches!(
                self.document.value(key),
                Value::List(_) | Value::Dict(_) | Value::Set(_)
            ) {
                return Err(YamlError::Refused);
            }
            let value = self.object(value_node, MAPPING_OBJECT_FRAME)?;
            match mapping
                .iter_mut()
                .find(|(existing, _)| self.document.same_key(*existing, key))
            {
                Some((_, slot)) => *slot = value,
                None => mapping.push((key, value)),
            }
        }
        Ok(mapping)
    }

    fn pairs_list(&mut self, id: NodeId) -> Result<Vec<ValueId>, YamlError> {
        let Body::Sequence(children) = self.node(id).body.clone() else {
            return Err(YamlError::Refused);
        };
        let mut items = Vec::new();
        for child in children {
            let Body::Mapping(pairs) = self.node(child).body.clone() else {
                return Err(YamlError::Refused);
            };
            let [(key_node, value_node)] = pairs.as_slice() else {
                return Err(YamlError::Refused);
            };
            let key = self.object(*key_node, PAIRS_OBJECT_FRAME)?;
            let value = self.object(*value_node, PAIRS_OBJECT_FRAME)?;
            items.push(self.document.push(Value::Tuple(key, value)));
        }
        Ok(items)
    }

    fn fill(&mut self, id: NodeId, value: ValueId) -> Result<(), YamlError> {
        let tag = self.node(id).tag.clone();
        let filled = match tag.as_str() {
            SEQ => {
                let Body::Sequence(children) = self.node(id).body.clone() else {
                    return Err(YamlError::Refused);
                };
                let mut items = Vec::new();
                for child in children {
                    items.push(self.object(child, SEQUENCE_OBJECT_FRAME)?);
                }
                Value::List(items)
            }
            OMAP | PAIRS => Value::List(self.pairs_list(id)?),
            SET => Value::Set(self.mapping(id)?.into_iter().map(|(key, _)| key).collect()),
            _ => Value::Dict(self.mapping(id)?),
        };
        self.document.set(value, filled);
        Ok(())
    }

    fn run(mut self, root: NodeId) -> Result<Document, YamlError> {
        let value = self.object(root, ROOT_OBJECT_FRAME)?;
        while let Some((id, target)) = self.pending.pop_front() {
            self.fill(id, target)?;
        }
        self.document.root = Some(value);
        Ok(self.document)
    }
}

fn construct_int(text: &str) -> Result<PyInt, YamlError> {
    let value = text.replace('_', "");
    let negative = value.starts_with('-');
    let Some(first) = value.chars().next() else {
        return Err(Crash::IndexError.into());
    };
    let unsigned = if matches!(first, '-' | '+') {
        value.get(1..).unwrap_or("")
    } else {
        value.as_str()
    };
    let invalid = |_| YamlError::Crash(Crash::ValueError);
    let magnitude = if unsigned.is_empty() {
        return Err(Crash::IndexError.into());
    } else if unsigned == "0" {
        PyInt::zero()
    } else if let Some(rest) = unsigned.strip_prefix("0b") {
        parse_int(rest, 2).map_err(invalid)?
    } else if let Some(rest) = unsigned.strip_prefix("0x") {
        parse_int(rest, 16).map_err(invalid)?
    } else if unsigned.starts_with('0') {
        parse_int(unsigned, 8).map_err(invalid)?
    } else if unsigned.contains(':') {
        let mut total = PyInt::zero();
        let mut base = PyInt::from_u64(1);
        let sixty = PyInt::from_u64(60);
        let parts = unsigned
            .split(':')
            .map(|part| parse_int(part, 10).map_err(invalid))
            .collect::<Result<Vec<_>, _>>()?;
        for digit in parts.iter().rev() {
            total = total.add(&digit.multiply(&base));
            base = base.multiply(&sixty);
        }
        total
    } else {
        parse_int(unsigned, 10).map_err(invalid)?
    };
    Ok(if negative {
        magnitude.negated()
    } else {
        magnitude
    })
}

fn construct_float(text: &str) -> Result<Option<f64>, YamlError> {
    let value = text.replace('_', "").to_lowercase();
    let Some(first) = value.chars().next() else {
        return Err(Crash::IndexError.into());
    };
    let sign = if first == '-' { -1.0 } else { 1.0 };
    let unsigned = if matches!(first, '-' | '+') {
        value.get(1..).unwrap_or("")
    } else {
        value.as_str()
    };
    if unsigned == ".inf" {
        return Ok(Some(sign * f64::INFINITY));
    }
    if unsigned == ".nan" {
        return Ok(None);
    }
    let invalid = |_| YamlError::Crash(Crash::ValueError);
    if unsigned.contains(':') {
        let parts = unsigned
            .split(':')
            .map(|part| parse_float(part).map_err(invalid))
            .collect::<Result<Vec<_>, _>>()?;
        let mut total = 0.0;
        let mut base = 1.0_f64;
        for digit in parts.iter().rev() {
            total += digit * base;
            base *= 60.0;
        }
        return Ok(Some(sign * total));
    }
    Ok(Some(sign * parse_float(unsigned).map_err(invalid)?))
}

fn construct_timestamp(text: &str) -> Result<Value, YamlError> {
    let parts = timestamp_parts(text, false).ok_or(Crash::AttributeError)?;
    let invalid = YamlError::Crash(Crash::ValueError);
    let date = Date::new(parts.year, parts.month, parts.day).ok_or(invalid)?;
    let Some(clock) = parts.clock else {
        return Ok(Value::Date(date));
    };
    if !(0..24).contains(&clock.hour)
        || !(0..60).contains(&clock.minute)
        || !(0..60).contains(&clock.second)
    {
        return Err(invalid);
    }
    let micro = clock
        .fraction
        .as_deref()
        .filter(|fraction| !fraction.is_empty())
        .map_or(0, |fraction| {
            let mut digits: String = fraction.chars().take(6).collect();
            while digits.len() < 6 {
                digits.push('0');
            }
            digits.parse::<i64>().unwrap_or(0)
        });
    let offset = match clock.zone {
        None => None,
        Some(Zone::Utc) => Some(0),
        Some(Zone::Offset {
            negative,
            hours,
            minutes,
        }) => {
            let magnitude = (hours * 60 + minutes) * 60 * 1_000_000;
            if magnitude >= MAX_OFFSET {
                return Err(invalid);
            }
            Some(if negative { -magnitude } else { magnitude })
        }
    };
    Ok(Value::DateTime {
        local: local_micros(date, clock.hour, clock.minute, clock.second, micro),
        offset,
    })
}

pub fn safe_load(source: &str) -> Result<Document, YamlError> {
    if !source.chars().all(printable) {
        return Err(YamlError::Refused);
    }
    let mut composer = Composer {
        nodes: Vec::new(),
        anchors: HashMap::new(),
        parser: Parser::new(source),
    };
    let Some(root) = composer.document()? else {
        return Ok(Document::default());
    };
    let constructor = Constructor {
        nodes: composer.nodes,
        document: Document::default(),
        constructed: HashMap::new(),
        pending: VecDeque::new(),
        nan: None,
    };
    constructor.run(root)
}

#[cfg(test)]
mod tests {
    use super::{MAX_NESTING, Value, YamlError, is_float, is_int, is_timestamp, safe_load};
    use crate::crash::Crash;

    #[test]
    fn plain_scalars_resolve_like_pyyaml() {
        for float in [
            "1.5",
            "1.e+5",
            ".5",
            "-.inf",
            ".NaN",
            "190:20:30.15",
            "1_0.5",
            "1.",
        ] {
            assert!(is_float(float), "{float}");
        }
        for not_float in ["1e3", "1.5e3", ".", "1:60.5", ".nan5"] {
            assert!(!is_float(not_float), "{not_float}");
        }
        for int in [
            "0", "0x1F", "0o17", "017", "0b11", "1_000", "1:30", "+12", "0_", "0b_",
        ] {
            assert!(is_int(int) || int == "0o17", "{int}");
        }
        assert!(!is_int("0o17"));
        assert!(is_timestamp("2024-10-09"));
        assert!(is_timestamp("2024-1-9 1:00:00"));
        assert!(!is_timestamp("2024-1-9"));
        assert!(is_timestamp("2024-10-09T10:00:00.5+05:30"));
    }

    #[test]
    fn flow_nesting_stops_only_at_the_composer_limit_like_python_recursion() {
        let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(safe_load(&nested(MAX_NESTING)).is_ok());
        assert_eq!(
            Err(YamlError::Crash(Crash::RecursionError)),
            safe_load(&nested(MAX_NESTING + 1)).map(|_| ())
        );
    }

    #[test]
    fn construction_errors_follow_python() {
        assert_eq!(
            Err(YamlError::Crash(Crash::ValueError)),
            safe_load("[0b_]").map(|_| ())
        );
        assert_eq!(
            Err(YamlError::Crash(Crash::KeyError)),
            safe_load("!!bool x").map(|_| ())
        );
        assert_eq!(
            Err(YamlError::Refused),
            safe_load("[&a x, &a y]").map(|_| ())
        );
        assert_eq!(Err(YamlError::Refused), safe_load("&a.b x").map(|_| ()));
        assert_eq!(Err(YamlError::Refused), safe_load("{[a]: 1}").map(|_| ()));
    }

    #[test]
    fn escaped_surrogates_stay_code_points_of_their_own() {
        let document =
            safe_load(r#"{"\ud83d\ude00": 1, "\U0001F600": 2, "\uD800": !!str 3}"#).unwrap();
        let root = document.root().unwrap();
        let Value::Dict(pairs) = document.value(root) else {
            panic!("{:?}", document.value(root));
        };
        assert_eq!(3, pairs.len());
        let Value::Str(lone) = document.value(pairs[2].0) else {
            panic!("{:?}", document.value(pairs[2].0));
        };
        assert_eq!(None, lone.to_text());
        assert_eq!(&[0xd800], lone.to_pystr().units());
        assert_eq!(
            Err(YamlError::Crash(Crash::ValueError)),
            safe_load(r#"!!int "\uD800""#).map(|_| ())
        );
        assert_eq!(
            Err(YamlError::Refused),
            safe_load(r#"!!binary "\uD800""#).map(|_| ())
        );
    }

    #[test]
    fn a_mapping_merged_into_itself_keeps_only_its_own_keys() {
        let document = safe_load("&a {<<: *a, b: 1}").unwrap();
        let root = document.root().unwrap();
        let Value::Dict(pairs) = document.value(root) else {
            panic!("{:?}", document.value(root));
        };
        assert_eq!(1, pairs.len());
        assert!(document.get(root, "b").is_some());
    }
}
