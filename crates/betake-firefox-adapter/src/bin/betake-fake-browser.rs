use std::error::Error;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Duration;

use betake_firefox_adapter::extension_wire::{
    CHANNEL_ENV, Frame, FrameDecoder, PROTOCOL_NAME, SUPPORTED_VERSIONS, encode_binary,
    encode_message,
};
use serde_json::{Map, Value, json};

const SCRIPT_ENV: &str = "BETAKE_FAKE_BROWSER_SCRIPT";
const RECORD_ENV: &str = "BETAKE_FAKE_BROWSER_RECORD";
const REQUEST_ID: &str = "$id";
const READ_BYTES: usize = 1 << 16;

type Failure = Box<dyn Error>;

struct Browser {
    channel: UnixStream,
    decoder: FrameDecoder,
    replies: Vec<Value>,
    deferred: Vec<u8>,
    record: Option<File>,
}

fn substitute(value: &Value, id: &Value) -> Value {
    match value {
        Value::String(text) if text == REQUEST_ID => id.clone(),
        Value::String(text) => Value::String(text.replace(REQUEST_ID, &id.to_string())),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| substitute(item, id)).collect())
        }
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, field)| (name.clone(), substitute(field, id)))
                .collect(),
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

fn matches(expected: Option<&Value>, given: Option<&Value>) -> bool {
    expected.and_then(Value::as_object).is_none_or(|expected| {
        expected
            .iter()
            .all(|(name, value)| given.and_then(|given| given.get(name)) == Some(value))
    })
}

fn unhex(text: &str) -> Result<Vec<u8>, Failure> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return Err("payload_hex must hold pairs of hexadecimal digits".into());
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

fn pause(script: &Value, field: &str) -> Result<(), Failure> {
    if let Some(ms) = script.get(field).and_then(Value::as_u64) {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?
            .block_on(async { tokio::time::sleep(Duration::from_millis(ms)).await });
    }
    Ok(())
}

fn fill(result: &mut Value, lengths: Option<&Value>) {
    let (Value::Object(fields), Some(Value::Object(lengths))) = (result, lengths) else {
        return;
    };
    for (name, length) in lengths {
        if let Some(length) = length
            .as_u64()
            .and_then(|length| usize::try_from(length).ok())
        {
            fields.insert(name.clone(), Value::String("u".repeat(length)));
        }
    }
}

fn frames(sends: Option<&Value>, id: &Value) -> Result<Vec<u8>, Failure> {
    let mut out = Vec::new();
    for send in sends.and_then(Value::as_array).into_iter().flatten() {
        if let Some(Value::Object(event)) = send.get("event") {
            let mut message = Map::new();
            message.insert("type".into(), "event".into());
            message.extend(event.clone());
            out.extend(encode_message(&serde_json::to_vec(&substitute(
                &Value::Object(message),
                id,
            ))?)?);
        } else if let Some(binary) = send.get("binary") {
            let header = substitute(binary.get("header").unwrap_or(&Value::Null), id);
            let payload = unhex(
                binary
                    .get("payload_hex")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )?;
            out.extend(encode_binary(&serde_json::to_vec(&header)?, &payload)?);
        } else {
            return Err(
                format!("the script sends neither an event nor a binary frame: {send}").into(),
            );
        }
    }
    Ok(out)
}

impl Browser {
    fn note(&mut self, line: &Value) -> Result<(), Failure> {
        if let Some(record) = &mut self.record {
            record.write_all(format!("{line}\n").as_bytes())?;
        }
        Ok(())
    }

    fn next_message(&mut self) -> Result<Option<Value>, Failure> {
        loop {
            match self.decoder.next_frame()? {
                Some(Frame::Message(body)) => return Ok(Some(serde_json::from_slice(&body)?)),
                Some(Frame::Binary { .. }) => return Err("the adapter sent a binary frame".into()),
                None => {}
            }
            let mut chunk = vec![0; READ_BYTES];
            let read = self.channel.read(&mut chunk)?;
            if read == 0 {
                return Ok(None);
            }
            self.decoder.extend(chunk.get(..read).unwrap_or_default());
        }
    }

    fn answer(&mut self, request: &Value) -> Result<Option<u8>, Failure> {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str);
        let scripted = self.replies.iter().position(|reply| {
            reply.get("method").and_then(Value::as_str) == method
                && matches(reply.get("params"), request.get("params"))
        });
        let reply = match scripted {
            Some(index)
                if self
                    .replies
                    .get(index)
                    .and_then(|reply| reply.get("repeat"))
                    == Some(&Value::Bool(true)) =>
            {
                self.replies.get(index).cloned().unwrap_or_default()
            }
            Some(index) => self.replies.remove(index),
            None if method == Some("quit") => json!({"result": {}, "exit": 0}),
            None => json!({"error": {"class": "unsupported"}}),
        };
        let mut out = frames(reply.get("send"), &id)?;
        let response = if reply.get("silent") == Some(&Value::Bool(true)) {
            None
        } else if let Some(error) = reply.get("error") {
            Some(json!({"type": "response", "id": id, "error": substitute(error, &id)}))
        } else {
            let mut result = substitute(reply.get("result").unwrap_or(&json!({})), &id);
            fill(&mut result, reply.get("fill"));
            Some(json!({"type": "response", "id": id, "result": result}))
        };
        if let Some(response) = response {
            out.extend(encode_message(&serde_json::to_vec(&response)?)?);
        }
        pause(&reply, "delay_ms")?;
        if reply.get("defer") == Some(&Value::Bool(true)) {
            self.deferred.extend(out);
            return Ok(None);
        }
        let mut written = if reply.get("keep_deferred") == Some(&Value::Bool(true)) {
            Vec::new()
        } else {
            std::mem::take(&mut self.deferred)
        };
        written.extend(out);
        self.channel.write_all(&written)?;
        Ok(reply
            .get("exit")
            .and_then(Value::as_u64)
            .and_then(|code| u8::try_from(code).ok()))
    }
}

fn play() -> Result<u8, Failure> {
    let path = std::env::var_os(CHANNEL_ENV).ok_or("BETAKE_FIREFOX_CHANNEL is not set")?;
    let script: Value = match std::env::var_os(SCRIPT_ENV) {
        Some(script) => serde_json::from_slice(&std::fs::read(script)?)?,
        None => json!({}),
    };
    let record = std::env::var_os(RECORD_ENV)
        .map(|record| OpenOptions::new().create(true).append(true).open(record))
        .transpose()?;
    pause(&script, "connect_after_ms")?;
    let mut browser = Browser {
        channel: UnixStream::connect(path)?,
        decoder: FrameDecoder::default(),
        replies: script
            .get("replies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        deferred: Vec::new(),
        record,
    };
    browser.note(&json!({"connected": {"pid": std::process::id()}}))?;
    let hello = script.get("hello").cloned().unwrap_or_else(
        || json!({"type": "hello", "protocol": PROTOCOL_NAME, "versions": SUPPORTED_VERSIONS}),
    );
    if !hello.is_null() {
        browser
            .channel
            .write_all(&encode_message(&serde_json::to_vec(&hello)?)?)?;
    }
    let Some(welcome) = browser.next_message()? else {
        return Ok(0);
    };
    browser.note(&json!({"received": welcome}))?;
    let welcomed = welcome.get("type").and_then(Value::as_str) == Some("welcome")
        && welcome
            .get("version")
            .and_then(Value::as_i64)
            .is_some_and(|version| SUPPORTED_VERSIONS.contains(&version));
    if !welcomed {
        return Ok(0);
    }
    let greeting = frames(script.get("after_welcome"), &Value::Null)?;
    browser.channel.write_all(&greeting)?;
    while let Some(message) = browser.next_message()? {
        browser.note(&json!({"received": message}))?;
        if message.get("type").and_then(Value::as_str) != Some("request") {
            continue;
        }
        if let Some(code) = browser.answer(&message)? {
            return Ok(code);
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    match play() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("betake-fake-browser: {error}");
            ExitCode::from(70)
        }
    }
}
