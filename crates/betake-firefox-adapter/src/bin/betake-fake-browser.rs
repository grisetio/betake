use std::collections::HashMap;
use std::error::Error;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use betake_firefox_adapter::clock::wall_ns;
use betake_firefox_adapter::extension_wire::{
    CHANNEL_ENV, Frame, FrameDecoder, PROTOCOL_NAME, SUPPORTED_VERSIONS, encode_binary,
    encode_message,
};
use serde_json::{Map, Value, json};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::Instant;

const SCRIPT_ENV: &str = "BETAKE_FAKE_BROWSER_SCRIPT";
const PRIVATE_SCRIPT_ENV: &str = "BETAKE_FAKE_BROWSER_PRIVATE_SCRIPT";
const MAIN_PROFILE_ENV: &str = "BETAKE_FAKE_BROWSER_MAIN_PROFILE";
const RECORD_ENV: &str = "BETAKE_FAKE_BROWSER_RECORD";
const PEER_HELPER_ENV: &str = "BETAKE_FAKE_BROWSER_PEER_HELPER";
const REQUEST_ID: &str = "$id";
const PROCESS_ID: &str = "$pid";
const READ_BYTES: usize = 1 << 16;

type Failure = Box<dyn Error>;

struct StreamGenerator {
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
    ignore_stop: bool,
    thread: Option<JoinHandle<()>>,
}

struct Browser {
    reader: UnixStream,
    writer: Arc<Mutex<UnixStream>>,
    decoder: FrameDecoder,
    replies: Vec<Value>,
    deferred: Vec<u8>,
    record: Option<File>,
    generators: HashMap<u64, StreamGenerator>,
}

fn write_all(writer: &Arc<Mutex<UnixStream>>, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    writer
        .lock()
        .map_err(|_| std::io::Error::other("writer lock poisoned"))?
        .write_all(bytes)
}

fn stamp_payload(payload: &mut [u8], seq: u64) {
    if payload.len() >= 20 {
        payload[4..12].copy_from_slice(&wall_ns().to_be_bytes());
        payload[12..20].copy_from_slice(&seq.to_be_bytes());
    }
}

fn build_stream_frame(
    stream: u64,
    kind: &str,
    width: u32,
    height: u32,
    seq: u64,
    key: bool,
    payload: &mut [u8],
) -> Result<Vec<u8>, Failure> {
    stamp_payload(payload, seq);
    let header = if kind == "h264" {
        json!({
            "type": "frame",
            "stream": stream,
            "codec": "h264",
            "composite": seq,
            "timestamp_us": seq * 16_667,
            "key": key,
            "width": width,
            "height": height,
            "profile": "42e01f",
            "source": {"x": 0, "y": 0, "width": width, "height": height},
            "device_pixel_ratio": 1,
        })
    } else {
        json!({
            "type": "frame",
            "stream": stream,
            "width": width,
            "height": height,
        })
    };
    Ok(encode_binary(&serde_json::to_vec(&header)?, payload)?)
}

fn substitute(value: &Value, id: &Value) -> Value {
    let pid = std::process::id();
    match value {
        Value::String(text) if text == REQUEST_ID => id.clone(),
        Value::String(text) if text == PROCESS_ID => Value::from(pid),
        Value::String(text) => Value::String(
            text.replace(REQUEST_ID, &id.to_string())
                .replace(PROCESS_ID, &pid.to_string()),
        ),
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

fn append_record(record: &mut Option<File>, line: &Value) -> Result<(), Failure> {
    if let Some(record) = record {
        record.write_all(format!("{line}\n").as_bytes())?;
        record.flush()?;
    }
    Ok(())
}

fn install_sigterm_trap(mode: &str, record_path: Option<PathBuf>) -> Result<(), Failure> {
    let exit_on_signal = match mode {
        "ignore" => false,
        "exit" => true,
        other => return Err(format!("unknown trap_sigterm mode: {other}").into()),
    };
    let (ready_tx, ready_rx) = mpsc::channel();
    thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = ready_tx.send(Err("could not start signal runtime".to_owned()));
            return;
        };
        runtime.block_on(async move {
            let mut sigterm = match signal(SignalKind::terminate()) {
                Ok(sigterm) => sigterm,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            while sigterm.recv().await.is_some() {
                if let Some(path) = &record_path
                    && let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
                {
                    let _ = writeln!(
                        file,
                        "{}",
                        json!({"signal": "SIGTERM", "pid": std::process::id()})
                    );
                    let _ = file.flush();
                }
                if exit_on_signal {
                    std::process::exit(0);
                }
            }
        });
    });
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.into()),
        Err(error) => Err(error.into()),
    }
}

fn profile_argument() -> Option<PathBuf> {
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "-profile" {
            return arguments.next().map(PathBuf::from);
        }
    }
    None
}

impl Browser {
    fn note(&mut self, line: &Value) -> Result<(), Failure> {
        append_record(&mut self.record, line)
    }

    fn next_message(&mut self) -> Result<Option<Value>, Failure> {
        loop {
            match self.decoder.next_frame()? {
                Some(Frame::Message(body)) => return Ok(Some(serde_json::from_slice(&body)?)),
                Some(Frame::Binary { .. }) => return Err("the adapter sent a binary frame".into()),
                None => {}
            }
            let mut chunk = vec![0; READ_BYTES];
            let read = self.reader.read(&mut chunk)?;
            if read == 0 {
                return Ok(None);
            }
            self.decoder.extend(chunk.get(..read).unwrap_or_default());
        }
    }

    fn start_generator(&mut self, stream: u64, spec: &Value) -> Result<(), Failure> {
        let kind = spec
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("jpeg")
            .to_owned();
        let fps = spec
            .get("fps")
            .and_then(Value::as_f64)
            .unwrap_or(60.0)
            .max(1.0);
        let count = spec.get("count").and_then(Value::as_u64);
        let duration_ms = spec.get("duration_ms").and_then(Value::as_u64);
        let payload_bytes = spec
            .get("payload_bytes")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(1024)
            .max(20);
        let width = spec
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(1280);
        let height = spec
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(720);
        let key_every = spec
            .get("key_every")
            .and_then(Value::as_u64)
            .unwrap_or(60)
            .max(1);
        let ignore_stop = spec
            .get("ignore_stop")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let stop = Arc::new(AtomicBool::new(false));
        let keyframe = Arc::new(AtomicBool::new(false));
        let writer = Arc::clone(&self.writer);
        let thread_stop = Arc::clone(&stop);
        let thread_keyframe = Arc::clone(&keyframe);
        let thread = thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let mut payload = vec![0x2a; payload_bytes];
                if kind == "h264" {
                    payload[..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                } else {
                    payload[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xe0]);
                }
                let started = Instant::now();
                let interval = Duration::from_secs_f64(1.0 / fps);
                let mut seq = 0u64;
                while !thread_stop.load(Ordering::Acquire) {
                    if let Some(limit) = count
                        && seq >= limit
                    {
                        break;
                    }
                    if let Some(limit_ms) = duration_ms
                        && started.elapsed() >= Duration::from_millis(limit_ms)
                    {
                        break;
                    }
                    let target =
                        started + interval.saturating_mul(u32::try_from(seq).unwrap_or(u32::MAX));
                    if let Some(wait) = target.checked_duration_since(Instant::now()) {
                        tokio::time::sleep(wait).await;
                    }
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    seq += 1;
                    let forced = thread_keyframe.swap(false, Ordering::AcqRel);
                    let key = seq == 1 || forced || (seq - 1).is_multiple_of(key_every);
                    let Ok(frame) =
                        build_stream_frame(stream, &kind, width, height, seq, key, &mut payload)
                    else {
                        break;
                    };
                    if write_all(&writer, &frame).is_err() {
                        break;
                    }
                }
            });
        });
        if let Some(mut old) = self.generators.insert(
            stream,
            StreamGenerator {
                stop,
                keyframe,
                ignore_stop,
                thread: Some(thread),
            },
        ) {
            old.stop.store(true, Ordering::Release);
            if let Some(handle) = old.thread.take() {
                let _ = handle.join();
            }
        }
        Ok(())
    }

    fn stop_generator(&mut self, stream: u64) {
        let Some(generator) = self.generators.get(&stream) else {
            return;
        };
        if generator.ignore_stop {
            return;
        }
        if let Some(mut generator) = self.generators.remove(&stream) {
            generator.stop.store(true, Ordering::Release);
            if let Some(handle) = generator.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn stop_all_generators(&mut self) {
        for (_, mut generator) in self.generators.drain() {
            generator.stop.store(true, Ordering::Release);
            if let Some(handle) = generator.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn answer(&mut self, request: &Value) -> Result<Option<u8>, Failure> {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str);
        if method == Some("stream_stop")
            && let Some(stream) = request
                .get("params")
                .and_then(|params| params.get("stream"))
                .and_then(Value::as_u64)
        {
            self.stop_generator(stream);
        }
        if method == Some("stream_control")
            && request
                .get("params")
                .and_then(|params| params.get("keyframe"))
                == Some(&Value::Bool(true))
            && let Some(stream) = request
                .get("params")
                .and_then(|params| params.get("stream"))
                .and_then(Value::as_u64)
            && let Some(generator) = self.generators.get(&stream)
        {
            generator.keyframe.store(true, Ordering::Release);
        }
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
        if reply.get("silent") != Some(&Value::Bool(true)) {
            if let Some(raw) = reply.get("raw_response").and_then(Value::as_str) {
                let rendered = raw.replace(REQUEST_ID, &id.to_string());
                out.extend(encode_message(rendered.as_bytes())?);
            } else if let Some(depth) = reply
                .get("deep_result")
                .and_then(Value::as_u64)
                .and_then(|depth| usize::try_from(depth).ok())
            {
                let rendered = format!(
                    r#"{{"type":"response","id":{id},"result":{{"value":{}"ok"{}}}}}"#,
                    "[".repeat(depth),
                    "]".repeat(depth),
                );
                out.extend(encode_message(rendered.as_bytes())?);
            } else if let Some(error) = reply.get("error") {
                let response =
                    json!({"type": "response", "id": id, "error": substitute(error, &id)});
                out.extend(encode_message(&serde_json::to_vec(&response)?)?);
            } else {
                let mut result = substitute(reply.get("result").unwrap_or(&json!({})), &id);
                fill(&mut result, reply.get("fill"));
                let response = json!({"type": "response", "id": id, "result": result});
                out.extend(encode_message(&serde_json::to_vec(&response)?)?);
            }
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
        write_all(&self.writer, &written)?;
        if let Some(spec) = reply.get("stream_generator")
            && let Some(stream) = request
                .get("params")
                .and_then(|params| params.get("stream"))
                .and_then(Value::as_u64)
        {
            self.start_generator(stream, spec)?;
        }
        Ok(reply
            .get("exit")
            .and_then(Value::as_u64)
            .and_then(|code| u8::try_from(code).ok()))
    }
}

fn run_peer_helper(path: &std::ffi::OsStr) -> Result<u8, Failure> {
    let mut channel = UnixStream::connect(path)?;
    let hello = json!({"type": "hello", "protocol": PROTOCOL_NAME, "versions": SUPPORTED_VERSIONS});
    let _ = channel.write_all(&encode_message(&serde_json::to_vec(&hello)?)?);
    let mut drain = [0u8; 64];
    while channel.read(&mut drain).unwrap_or(0) > 0 {}
    Ok(0)
}

fn wait_forever() -> ! {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap_or_else(|_| std::process::exit(70));
    runtime.block_on(std::future::pending())
}

fn play() -> Result<u8, Failure> {
    let path = std::env::var_os(CHANNEL_ENV).ok_or("BETAKE_FIREFOX_CHANNEL is not set")?;
    if std::env::var_os(PEER_HELPER_ENV).is_some() {
        return run_peer_helper(&path);
    }
    let profile = profile_argument();
    let use_private_script = std::env::var_os(PRIVATE_SCRIPT_ENV).is_some()
        && match (profile.as_ref(), std::env::var_os(MAIN_PROFILE_ENV)) {
            (Some(found), Some(main)) => found.as_os_str() != main,
            _ => false,
        };
    let script_path = if use_private_script {
        std::env::var_os(PRIVATE_SCRIPT_ENV)
    } else {
        std::env::var_os(SCRIPT_ENV)
    };
    let script: Value = match script_path {
        Some(script) => serde_json::from_slice(&std::fs::read(script)?)?,
        None => json!({}),
    };
    let record_path = std::env::var_os(RECORD_ENV).map(PathBuf::from);
    let mut record = record_path
        .as_ref()
        .map(|record| OpenOptions::new().create(true).append(true).open(record))
        .transpose()?;

    if let Some(mode) = script.get("trap_sigterm").and_then(Value::as_str) {
        install_sigterm_trap(mode, record_path)?;
    }
    if let Some(text) = script.get("print_stdout").and_then(Value::as_str) {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()?;
    }
    if let Some(text) = script.get("print_stderr").and_then(Value::as_str) {
        let mut stderr = std::io::stderr().lock();
        stderr.write_all(text.as_bytes())?;
        stderr.flush()?;
    }
    if let Some(keys) = script.get("record_env_keys").and_then(Value::as_array) {
        let mut captured = Map::new();
        for key in keys.iter().filter_map(Value::as_str) {
            let value = std::env::var(key).map_or(Value::Null, Value::String);
            captured.insert(key.to_owned(), value);
        }
        append_record(&mut record, &json!({"env": captured}))?;
    }
    let mut started = Map::new();
    started.insert("pid".into(), Value::from(std::process::id()));
    if let Some(profile) = &profile {
        started.insert(
            "profile".into(),
            Value::String(profile.to_string_lossy().into_owned()),
        );
    }
    append_record(&mut record, &json!({"started": started}))?;

    if let Some(code) = script
        .get("exit_before_connect")
        .and_then(Value::as_u64)
        .and_then(|code| u8::try_from(code).ok())
    {
        pause(&script, "exit_after_ms")?;
        return Ok(code);
    }
    if script.get("remove_extension") == Some(&Value::Bool(true)) {
        if let Some(profile) = profile_argument() {
            let _ =
                std::fs::remove_file(profile.join("extensions").join("driver@betake.invalid.xpi"));
        }
        wait_forever();
    }
    if script.get("never_connect") == Some(&Value::Bool(true)) {
        wait_forever();
    }
    if script.get("wrong_peer") == Some(&Value::Bool(true)) {
        let executable = std::env::current_exe()?;
        let mut helper = Command::new(executable)
            .env(PEER_HELPER_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let _ = helper.wait();
        wait_forever();
    }

    pause(&script, "connect_after_ms")?;
    let reader = UnixStream::connect(path)?;
    let writer = Arc::new(Mutex::new(reader.try_clone()?));
    let mut browser = Browser {
        reader,
        writer,
        decoder: FrameDecoder::default(),
        replies: script
            .get("replies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        deferred: Vec::new(),
        record,
        generators: HashMap::new(),
    };
    browser.note(&json!({"connected": {"pid": std::process::id()}}))?;
    if let Some(raw_hex) = script.get("raw_hello_hex").and_then(Value::as_str) {
        write_all(&browser.writer, &unhex(raw_hex)?)?;
    } else {
        let hello = script.get("hello").cloned().unwrap_or_else(
            || json!({"type": "hello", "protocol": PROTOCOL_NAME, "versions": SUPPORTED_VERSIONS}),
        );
        if !hello.is_null() {
            let hello = substitute(&hello, &Value::Null);
            write_all(
                &browser.writer,
                &encode_message(&serde_json::to_vec(&hello)?)?,
            )?;
        }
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
    write_all(&browser.writer, &greeting)?;
    while let Some(message) = browser.next_message()? {
        browser.note(&json!({"received": message}))?;
        if message.get("type").and_then(Value::as_str) != Some("request") {
            continue;
        }
        if let Some(code) = browser.answer(&message)? {
            browser.stop_all_generators();
            return Ok(code);
        }
    }
    browser.stop_all_generators();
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
