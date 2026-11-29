use std::io::{self, Read, Write};

use thiserror::Error;

use crate::json::{self, JsonError, Style, Value};

const PROTOCOL: &str = "betake-adapter";
const MAJOR: i128 = 3;
const REQUEST_ID: &str = "$request_id";
const SYNC: &str = "sync";
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Debug, Error)]
pub enum Failure {
    #[error("the input closed")]
    Closed,
    #[error(transparent)]
    Json(#[from] JsonError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0} is missing")]
    Missing(&'static str),
    #[error("{0} has a type the fake adapter cannot use")]
    Type(&'static str),
    #[error("{0} is not valid hexadecimal")]
    Hex(String),
}

fn read_frame(input: &mut impl Read) -> Result<Vec<u8>, Failure> {
    let mut length = [0_u8; 4];
    input.read_exact(&mut length).map_err(closed)?;
    let length = u64::from(u32::from_be_bytes(length));
    let mut payload = Vec::new();
    input.by_ref().take(length).read_to_end(&mut payload)?;
    if (payload.len() as u64) < length {
        return Err(Failure::Closed);
    }
    Ok(payload)
}

fn closed(error: io::Error) -> Failure {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        Failure::Closed
    } else {
        Failure::Io(error)
    }
}

fn read_message(input: &mut impl Read) -> Result<(Value, Vec<Vec<u8>>), Failure> {
    let payload = read_frame(input)?;
    let payload = payload.strip_prefix(UTF8_BOM).unwrap_or(&payload);
    let Value::Object(mut message) = json::parse(payload)? else {
        return Err(Failure::Type("a message"));
    };
    let count = match Value::remove(&mut message, "attachments") {
        None => 0,
        Some(Value::Int(count)) => count,
        Some(Value::Bool(flag)) => i128::from(flag),
        Some(_) => return Err(Failure::Type("an attachment count")),
    };
    let mut attachments = Vec::new();
    for _ in 0..count.max(0) {
        attachments.push(read_frame(input)?);
    }
    Ok((Value::Object(message), attachments))
}

fn frame(out: &mut Vec<u8>, payload: &[u8]) -> Result<(), Failure> {
    let length = u32::try_from(payload.len()).map_err(|_| Failure::Type("a frame"))?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

fn from_hex(text: &str) -> Result<Vec<u8>, Failure> {
    let invalid = || Failure::Hex(text.to_owned());
    let mut bytes = Vec::new();
    let mut characters = text.chars();
    while let Some(high) = characters.next() {
        if matches!(high, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}') {
            continue;
        }
        let low = characters.next().ok_or_else(invalid)?;
        let digit = |character: char| character.to_digit(16).ok_or_else(invalid);
        bytes.push(u8::try_from(digit(high)? * 16 + digit(low)?).map_err(|_| invalid())?);
    }
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn items(value: &Value, what: &'static str) -> Result<Vec<Value>, Failure> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::Str(text) => Ok(text.chars().map(|c| Value::Str(c.to_string())).collect()),
        Value::Object(entries) => Ok(entries
            .iter()
            .map(|(key, _)| Value::Str(key.clone()))
            .collect()),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => Err(Failure::Type(what)),
    }
}

fn set(value: &Value, what: &'static str) -> Result<Vec<Value>, Failure> {
    let mut members: Vec<Value> = Vec::new();
    for item in items(value, what)? {
        if !item.hashable() {
            return Err(Failure::Type(what));
        }
        if !members.iter().any(|member| member.equals(&item)) {
            members.push(item);
        }
    }
    Ok(members)
}

fn common(offered: &[Value], ours: &[Value]) -> Vec<Value> {
    let (walked, probed) = if ours.len() > offered.len() {
        (offered, ours)
    } else {
        (ours, offered)
    };
    walked
        .iter()
        .filter(|item| probed.iter().any(|other| other.equals(item)))
        .cloned()
        .collect()
}

fn greatest(values: Vec<Value>) -> Result<Value, Failure> {
    let mut values = values.into_iter();
    let mut greatest = values.next().unwrap_or(Value::Null);
    for value in values {
        if value
            .exceeds(&greatest)
            .ok_or(Failure::Type("a protocol minor"))?
        {
            greatest = value;
        }
    }
    Ok(greatest)
}

fn substitute(value: &Value, request_id: &Value) -> Value {
    match value {
        Value::Str(text) if text == REQUEST_ID => request_id.clone(),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), substitute(item, request_id)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute(item, request_id))
                .collect(),
        ),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) => {
            value.clone()
        }
    }
}

fn matches(expected: &Value, given: &Value) -> Result<bool, Failure> {
    let Value::Object(expected) = expected else {
        return Err(Failure::Type("a reply's arguments"));
    };
    for (key, value) in expected {
        let present = match given {
            Value::Object(_) => given.get(key).is_some(),
            Value::Array(items) => items.iter().any(|item| item.equals(&Value::text(key))),
            Value::Str(text) => text.contains(key.as_str()),
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
                return Err(Failure::Type("a request's arguments"));
            }
        };
        if !present {
            return Ok(false);
        }
        match given.get(key) {
            Some(found) if found.equals(value) => {}
            Some(_) => return Ok(false),
            None => return Err(Failure::Type("a request's arguments")),
        }
    }
    Ok(true)
}

fn exit_code(value: &Value) -> Result<i128, Failure> {
    let invalid = || Failure::Type("an exit code");
    match value {
        Value::Bool(flag) => Ok(i128::from(*flag)),
        Value::Int(code) => Ok(*code),
        Value::Float(code) if code.is_finite() => Ok(code.trunc() as i128),
        Value::Str(text) => {
            let text = text.trim();
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let well_formed = !digits.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__")
                && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
            if !well_formed {
                return Err(invalid());
            }
            text.replace('_', "").parse().map_err(|_| invalid())
        }
        Value::Float(_) | Value::Null | Value::Array(_) | Value::Object(_) => Err(invalid()),
    }
}

pub struct FakeAdapter<W: Write, R: Write> {
    script: Value,
    output: W,
    record: Option<R>,
    replies: Vec<Value>,
    pending: Vec<Value>,
    held: Vec<(Value, Value)>,
}

impl<W: Write, R: Write> FakeAdapter<W, R> {
    pub fn new(script: Value, output: W, record: Option<R>) -> Result<Self, Failure> {
        let Value::Object(_) = script else {
            return Err(Failure::Type("the script"));
        };
        let replies = match script.get("replies") {
            None => Vec::new(),
            Some(replies) => items(replies, "the script's replies")?
                .into_iter()
                .map(|reply| match reply {
                    Value::Object(_) => Ok(reply),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Int(_)
                    | Value::Float(_)
                    | Value::Str(_)
                    | Value::Array(_) => Err(Failure::Type("a reply")),
                })
                .collect::<Result<_, _>>()?,
        };
        Ok(Self {
            script,
            output,
            record,
            replies,
            pending: Vec::new(),
            held: Vec::new(),
        })
    }

    fn send(&mut self, message: Value, attachments_hex: Option<&Value>) -> Result<(), Failure> {
        let mut attachments = Vec::new();
        if let Some(blobs) = attachments_hex.filter(|blobs| blobs.truthy()) {
            for blob in items(blobs, "attachments_hex")? {
                let Value::Str(blob) = blob else {
                    return Err(Failure::Type("an attachment"));
                };
                attachments.push(from_hex(&blob)?);
            }
        }
        let Value::Object(mut body) = message else {
            return Err(Failure::Type("a message"));
        };
        if !attachments.is_empty() {
            let count = i128::try_from(attachments.len()).map_err(|_| Failure::Type("a count"))?;
            Value::insert(&mut body, "attachments", Value::Int(count));
        }
        let data = Value::Object(body).dump(Style::Compact, false)?;
        let mut out = Vec::new();
        frame(&mut out, data.as_bytes())?;
        for blob in &attachments {
            frame(&mut out, blob)?;
        }
        self.output.write_all(&out)?;
        self.output.flush()?;
        Ok(())
    }

    fn send_events(&mut self, events: Option<&Value>, request_id: &Value) -> Result<(), Failure> {
        let Some(events) = events else {
            return Ok(());
        };
        for event in items(events, "a list of events")? {
            let name = event
                .get("event")
                .ok_or(Failure::Missing("an event's name"))?;
            let data = event
                .get("data")
                .ok_or(Failure::Missing("an event's data"))?;
            let message = Value::object([
                ("type", Value::text("event")),
                ("event", name.clone()),
                ("data", substitute(data, request_id)),
            ]);
            self.send(message, event.get("attachments_hex"))?;
        }
        Ok(())
    }

    fn note(&mut self, message: &Value, attachments: &[Vec<u8>]) -> Result<(), Failure> {
        let Some(record) = &mut self.record else {
            return Ok(());
        };
        let line = Value::Object(vec![
            ("received".to_owned(), message.clone()),
            (
                "attachments_hex".to_owned(),
                Value::Array(
                    attachments
                        .iter()
                        .map(|blob| Value::Str(hex(blob)))
                        .collect(),
                ),
            ),
        ])
        .dump(Style::Spaced, true)?;
        record.write_all(format!("{line}\n").as_bytes())?;
        record.flush()?;
        Ok(())
    }

    fn greet(&mut self, hello: &Value) -> Result<bool, Failure> {
        let empty = Value::Object(Vec::new());
        let welcome = self.script.get("welcome").unwrap_or(&empty).clone();
        let protocol = hello.get("protocol").unwrap_or(&empty);
        let (Value::Object(_), Value::Object(_)) = (&welcome, protocol) else {
            return Err(Failure::Type("a welcome or a hello's protocol"));
        };
        let major = welcome.get("major").cloned().unwrap_or(Value::Int(MAJOR));
        let offered = set(
            protocol.get("minors").unwrap_or(&Value::Array(Vec::new())),
            "a hello's minors",
        )?;
        let ours = set(
            welcome
                .get("minors")
                .unwrap_or(&Value::Array(vec![Value::Int(0)])),
            "the welcome's minors",
        )?;
        let common = common(&offered, &ours);
        let null = Value::Null;
        let named = |value: Option<&Value>, expected: &str| {
            value.unwrap_or(&null).equals(&Value::text(expected))
        };
        if !named(hello.get("type"), "hello") || !named(protocol.get("name"), PROTOCOL) {
            self.send(
                Value::object([
                    ("type", Value::text("violation")),
                    ("reason", Value::text("invalid_handshake")),
                    ("detail", Value::text("expected a hello for betake-adapter")),
                ]),
                None,
            )?;
            return Ok(false);
        }
        if !protocol.get("major").unwrap_or(&null).equals(&major) || common.is_empty() {
            let detail = format!("the fake adapter speaks major {}", major.shown());
            self.send(
                Value::object([
                    ("type", Value::text("refused")),
                    (
                        "error",
                        Value::object([
                            ("code", Value::text("incompatible_protocol")),
                            ("detail", Value::Str(detail)),
                        ]),
                    ),
                ]),
                None,
            )?;
            return Ok(false);
        }
        let engine = welcome.get("engine").cloned().unwrap_or_else(|| {
            Value::object([("name", Value::text("fake")), ("version", Value::text("0"))])
        });
        let capabilities = welcome
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| Value::Array(vec![Value::text("core")]));
        self.send(
            Value::object([
                ("type", Value::text("welcome")),
                (
                    "protocol",
                    Value::object([
                        ("name", Value::text(PROTOCOL)),
                        ("major", major),
                        ("minor", greatest(common)?),
                    ]),
                ),
                ("engine", engine),
                ("capabilities", capabilities),
            ]),
            None,
        )?;
        let after_welcome = self.script.get("after_welcome").cloned();
        self.send_events(after_welcome.as_ref(), &Value::Null)?;
        Ok(true)
    }

    fn finish(&mut self, request_id: &Value, reply: &Value) -> Result<(), Failure> {
        if let Some(error) = reply.get("error") {
            let message = Value::object([
                ("type", Value::text("result")),
                ("request_id", request_id.clone()),
                ("status", Value::text("failed")),
                ("error", substitute(error, request_id)),
            ]);
            return self.send(message, None);
        }
        let message = Value::object([
            ("type", Value::text("result")),
            ("request_id", request_id.clone()),
            ("status", Value::text("succeeded")),
            (
                "result",
                substitute(reply.get("result").unwrap_or(&Value::Null), request_id),
            ),
        ]);
        self.send(message, reply.get("attachments_hex"))
    }

    fn cancel(&mut self, request_id: &Value) -> Result<(), Failure> {
        if !request_id.hashable() {
            return Err(Failure::Type("a cancel's request_id"));
        }
        let pending = self.pending.iter().position(|id| id.equals(request_id));
        let held = self.held.iter().position(|(id, _)| id.equals(request_id));
        if pending.is_none() && held.is_none() {
            return Ok(());
        }
        if let Some(index) = pending {
            self.pending.remove(index);
        }
        if let Some(index) = held {
            self.held.remove(index);
        }
        self.send(
            Value::object([
                ("type", Value::text("result")),
                ("request_id", request_id.clone()),
                ("status", Value::text("failed")),
                ("error", Value::object([("kind", Value::text("cancelled"))])),
            ]),
            None,
        )
    }

    fn answer(&mut self, request: &Value) -> Result<Option<i128>, Failure> {
        let request_id = request
            .get("request_id")
            .ok_or(Failure::Missing("a request's request_id"))?;
        let operation = request
            .get("operation")
            .ok_or(Failure::Missing("a request's operation"))?;
        let syncing = operation.equals(&Value::text(SYNC));
        if syncing {
            for (held_id, held_reply) in std::mem::take(&mut self.held) {
                self.finish(&held_id, &held_reply)?;
            }
        }
        let mut found = None;
        for (index, candidate) in self.replies.iter().enumerate() {
            let named = candidate
                .get("operation")
                .ok_or(Failure::Missing("a reply's operation"))?;
            if !named.equals(operation) {
                continue;
            }
            let empty = Value::Object(Vec::new());
            let given = request
                .get("arguments")
                .ok_or(Failure::Missing("a request's arguments"))?;
            if matches(candidate.get("arguments").unwrap_or(&empty), given)? {
                found = Some(index);
                break;
            }
        }
        let reply = match found {
            Some(index) => {
                let reply = self.replies.get(index).cloned().unwrap_or(Value::Null);
                if !reply.get("repeat").is_some_and(Value::truthy) {
                    self.replies.remove(index);
                }
                reply
            }
            None if syncing => {
                Value::object([("operation", Value::text(SYNC)), ("result", Value::Null)])
            }
            None => {
                let detail = format!("the script has no reply for {}", operation.shown());
                self.send(
                    Value::object([
                        ("type", Value::text("result")),
                        ("request_id", request_id.clone()),
                        ("status", Value::text("failed")),
                        (
                            "error",
                            Value::object([
                                ("kind", Value::text("unexpected")),
                                ("detail", Value::Str(detail)),
                            ]),
                        ),
                    ]),
                    None,
                )?;
                return Ok(None);
            }
        };
        self.send_events(reply.get("send"), request_id)?;
        if let Some(code) = reply.get("exit") {
            return exit_code(code).map(Some);
        }
        if reply.get("await_cancel").is_some_and(Value::truthy) {
            if !request_id.hashable() {
                return Err(Failure::Type("a request's request_id"));
            }
            if !self.pending.iter().any(|id| id.equals(request_id)) {
                self.pending.push(request_id.clone());
            }
        } else if reply.get("await_sync").is_some_and(Value::truthy) {
            if !request_id.hashable() {
                return Err(Failure::Type("a request's request_id"));
            }
            match self.held.iter_mut().find(|(id, _)| id.equals(request_id)) {
                Some((_, slot)) => *slot = reply,
                None => self.held.push((request_id.clone(), reply)),
            }
        } else {
            self.finish(request_id, &reply)?;
        }
        Ok(None)
    }

    pub fn serve(&mut self, input: &mut impl Read) -> Result<i128, Failure> {
        match self.exchange(input) {
            Err(Failure::Closed) => Ok(0),
            ended => ended,
        }
    }

    fn exchange(&mut self, input: &mut impl Read) -> Result<i128, Failure> {
        let (hello, attachments) = read_message(input)?;
        self.note(&hello, &attachments)?;
        if !self.greet(&hello)? {
            return Ok(1);
        }
        loop {
            let (message, attachments) = read_message(input)?;
            self.note(&message, &attachments)?;
            let kind = message.get("type").unwrap_or(&Value::Null);
            if kind.equals(&Value::text("request")) {
                if let Some(code) = self.answer(&message)? {
                    return Ok(code);
                }
            } else if kind.equals(&Value::text("cancel")) {
                self.cancel(message.get("request_id").unwrap_or(&Value::Null))?;
            } else {
                self.send(
                    Value::object([
                        ("type", Value::text("violation")),
                        ("reason", Value::text("invalid_message")),
                        (
                            "detail",
                            Value::text("the fake adapter reads requests and cancels"),
                        ),
                    ]),
                    None,
                )?;
                return Ok(1);
            }
        }
    }
}
