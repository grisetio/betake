use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::fs::OFlags;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
use sha2::{Digest, Sha256};

use super::broker::{Event, FakeBroker, REQUEST_ID, Received, refuse_at};
use super::cases::{
    Case, Fixture, SocketMode, Stream, StreamMode, TIMED_OUT, frame_text, received_lines,
};
use crate::clock::{self, Deadline, seconds};
use crate::difflib::unified_diff;
use crate::json::{self, Format, Text, Value, backslash_decode, replace_bytes, splitlines};
use crate::process::{Status, send_signal, signal_by_number};
use crate::scratch::Scratch;

pub const BINARY_VARIABLE: &str = "BETAKE_BIN";
pub const SOCKET_VARIABLE: &str = "BETAKE_SOCKET_PATH";
pub const SEARCH_PATH: &str = "/usr/bin:/bin";
pub const SOCKET: &str = "<socket>";
pub const FILES: &str = "<files>";
pub const SKILL_HASH: &str = "<skill-hash>";
pub const SKILL_HASH_HEX: usize = 16;
const NO_REQUEST_ID: &str = "(no canonical UUIDv4 request id was sent)";
const SHOWN_DIFF_LINES: usize = 12;
const SHELL: &str = "/bin/sh";
const TERMINAL_READ_BYTES: usize = 65536;
const FIRST_POLL: Duration = Duration::from_millis(1);
const LONGEST_POLL: Duration = Duration::from_millis(10);
const LATE_OPENING: Duration = Duration::from_millis(100);
const UNOPENED_SOCKET: &str = "unopened.sock";

pub type Values = Vec<(&'static str, String)>;

pub fn hash_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .chars()
        .take(SKILL_HASH_HEX)
        .collect()
}

pub fn skill_hash(path: &Path) -> io::Result<String> {
    Ok(hash_hex(&std::fs::read(path)?))
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub exit: Status,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub connections: Vec<Vec<String>>,
    pub values: Values,
}

impl Outcome {
    pub const fn stream(&self, stream: Stream) -> &Vec<u8> {
        match stream {
            Stream::Stdout => &self.stdout,
            Stream::Stderr => &self.stderr,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Places {
    pub root: PathBuf,
    pub home: PathBuf,
    pub files: PathBuf,
    pub socket: PathBuf,
}

impl Places {
    pub fn under(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            home: root.join("home"),
            files: root.join("files"),
            socket: root.join("broker.sock"),
        }
    }

    pub fn substituted(&self, text: &Text) -> Text {
        text.replace(SOCKET, &self.socket.to_string_lossy())
            .replace(FILES, &self.files.to_string_lossy())
    }
}

pub fn environment(case: &Case, places: &Places) -> Vec<(String, Text)> {
    let mut built: Vec<(String, Text)> = vec![
        ("PATH".to_owned(), Text::from(SEARCH_PATH)),
        (
            "HOME".to_owned(),
            Text::from(places.home.to_string_lossy().as_ref()),
        ),
        (SOCKET_VARIABLE.to_owned(), Text::from(SOCKET)),
    ];
    for (name, value) in &case.env {
        let existing = built.iter().position(|(key, _)| key == name);
        match (value, existing) {
            (None, Some(index)) => {
                built.remove(index);
            }
            (None, None) => {}
            (Some(value), Some(index)) => {
                if let Some(slot) = built.get_mut(index) {
                    slot.1 = value.clone();
                }
            }
            (Some(value), None) => built.push((name.clone(), value.clone())),
        }
    }
    built
        .into_iter()
        .map(|(name, value)| (name, places.substituted(&value)))
        .collect()
}

fn os_string(text: &Text) -> io::Result<OsString> {
    text.surrogateescape()
        .map(OsString::from_vec)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} holds a surrogate that is not an escaped byte",
                    text.repr()
                ),
            )
        })
}

pub fn make_fixture(root: &Path, path: &str, fixture: &Fixture) -> io::Result<()> {
    let target = root.join(path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match fixture {
        Fixture::Text(text) => {
            let text = text.as_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the text holds a lone surrogate",
                )
            })?;
            std::fs::write(&target, text)
        }
        Fixture::Data(data) => std::fs::write(&target, data),
        Fixture::Size(size) => File::create(&target)?.set_len(*size),
        Fixture::Directory => match std::fs::create_dir(&target) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            Ok(()) | Err(_) => Ok(()),
        },
        Fixture::Fifo => {
            let made = Command::new("mkfifo")
                .arg(&target)
                .stdin(Stdio::null())
                .status()?;
            if made.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "mkfifo {} failed",
                    target.display()
                )))
            }
        }
        Fixture::Symlink(destination) => {
            std::os::unix::fs::symlink(os_string(destination)?, &target)
        }
    }
}

fn own_directory(places: &Places) -> io::Result<PathBuf> {
    let directory = places.root.join("bin");
    match std::fs::create_dir(&directory) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        Ok(()) | Err(_) => Ok(directory),
    }
}

fn copy_in_child_process(source: &Path, target: &Path) -> io::Result<()> {
    let copied = Command::new("cp")
        .arg(source)
        .arg(target)
        .stdin(Stdio::null())
        .status()?;
    if copied.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "cp {} {} failed",
            source.display(),
            target.display()
        )))
    }
}

pub fn command(case: &Case, executable: &Path, places: &Places) -> io::Result<Vec<OsString>> {
    let mut program = executable.as_os_str().to_owned();
    if case.alone {
        let name = case.program.as_ref().map_or_else(
            || executable.file_name().unwrap_or_default().to_owned(),
            OsString::from,
        );
        let copied = own_directory(places)?.join(name);
        copy_in_child_process(executable, &copied)?;
        program = copied.into_os_string();
    } else if let Some(name) = &case.program {
        let sibling = executable.parent().unwrap_or(Path::new("")).join(name);
        if sibling.is_file() {
            program = sibling.into_os_string();
        } else {
            let resolved = executable
                .canonicalize()
                .unwrap_or_else(|_| executable.to_path_buf());
            let resolved_sibling = resolved.parent().unwrap_or(Path::new("")).join(name);
            if resolved_sibling.is_file() {
                program = resolved_sibling.into_os_string();
            } else {
                let named = own_directory(places)?.join(name);
                std::os::unix::fs::symlink(&resolved, &named)?;
                program = named.into_os_string();
            }
        }
    }
    let mut arguments = vec![program];
    for argument in &case.args {
        arguments.push(os_string(&places.substituted(argument))?);
    }
    let closed: Vec<&str> = Stream::ALL
        .into_iter()
        .filter(|stream| case.mode(*stream) == StreamMode::Closed)
        .map(|stream| match stream {
            Stream::Stdout => "1>&-",
            Stream::Stderr => "2>&-",
        })
        .collect();
    if closed.is_empty() {
        return Ok(arguments);
    }
    let mut wrapped = vec![
        OsString::from(SHELL),
        OsString::from("-c"),
        OsString::from(format!("exec \"$0\" \"$@\" {}", closed.join(" "))),
    ];
    wrapped.extend(arguments);
    Ok(wrapped)
}

fn destination(mode: StreamMode) -> io::Result<Stdio> {
    Ok(match mode {
        StreamMode::Devnull => Stdio::null(),
        StreamMode::Broken => {
            let (reading, writing) = io::pipe()?;
            drop(reading);
            Stdio::from(writing)
        }
        StreamMode::Pipe | StreamMode::Closed => Stdio::piped(),
    })
}

fn open_terminal() -> io::Result<(OwnedFd, File)> {
    let leader = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    fcntl_setfd(&leader, FdFlags::CLOEXEC)?;
    grantpt(&leader)?;
    unlockpt(&leader)?;
    let name = ptsname(&leader, Vec::new())?;
    let follower = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(i32::try_from(OFlags::NOCTTY.bits()).unwrap_or(0))
        .open(OsStr::from_bytes(name.as_bytes()))?;
    let mut mode = tcgetattr(&follower)?;
    mode.make_raw();
    tcsetattr(&follower, OptionalActions::Flush, &mode)?;
    Ok((leader, follower))
}

struct Collected {
    buffer: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

fn collect(mut source: impl Read + Send + 'static) -> Collected {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let (sent, done) = mpsc::channel();
    let filling = Arc::clone(&buffer);
    std::thread::spawn(move || {
        let mut chunk = vec![0; TERMINAL_READ_BYTES];
        loop {
            match source.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    if let Ok(mut buffer) = filling.lock() {
                        buffer.extend_from_slice(chunk.get(..read).unwrap_or_default());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = sent.send(());
    });
    Collected { buffer, done }
}

impl Collected {
    fn wait(&self, timeout: Option<Duration>) -> bool {
        match timeout {
            Some(timeout) => !matches!(
                self.done.recv_timeout(timeout),
                Err(RecvTimeoutError::Timeout)
            ),
            None => self.done.recv().is_ok() || true,
        }
    }

    fn take(&self) -> Vec<u8> {
        self.buffer
            .lock()
            .map(|buffer| buffer.clone())
            .unwrap_or_default()
    }
}

fn communicate(
    child: &mut Child,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> io::Result<(Status, Vec<u8>, Vec<u8>)> {
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.unwrap_or_default();
        if !input.is_empty() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
    }
    let stdout = child.stdout.take().map(collect);
    let stderr = child.stderr.take().map(collect);
    let deadline = Deadline::after(timeout);
    let mut pause = FIRST_POLL;
    let mut exited = None;
    let finished = loop {
        if exited.is_none() {
            exited = child.try_wait()?;
        }
        let drained = [&stdout, &stderr]
            .into_iter()
            .flatten()
            .all(|collected| collected.wait(Some(Duration::ZERO)));
        if exited.is_some() && drained {
            break true;
        }
        if deadline.passed() {
            break false;
        }
        clock::sleep(pause.min(deadline.remaining()));
        pause = (pause * 2).min(LONGEST_POLL);
    };
    let status = match (finished, exited) {
        (true, Some(status)) => Status::of(status),
        (true, None) | (false, _) => {
            let _ = child.kill();
            for collected in [&stdout, &stderr].into_iter().flatten() {
                collected.wait(None);
            }
            child.wait()?;
            Status::Text(TIMED_OUT.to_owned())
        }
    };
    let out = stdout.as_ref().map(Collected::take).unwrap_or_default();
    let err = stderr.as_ref().map(Collected::take).unwrap_or_default();
    Ok((status, out, err))
}

fn run_binary(
    case: &Case,
    arguments: &[OsString],
    places: &Places,
    hanging: Option<&Event>,
) -> io::Result<(Status, Vec<u8>, Vec<u8>)> {
    let Some((program, rest)) = arguments.split_first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no program to run",
        ));
    };
    let mut terminal: Option<OwnedFd> = None;
    let mut started = Command::new(program);
    started.args(rest).env_clear().current_dir(&places.files);
    for (name, value) in environment(case, places) {
        started.env(name, os_string(&value)?);
    }
    let mut stdin = Stdio::piped();
    let mut stdout = destination(case.stdout)?;
    if case.terminal.any() {
        let (leader, follower) = open_terminal()?;
        terminal = Some(leader);
        if case.terminal.stdin {
            stdin = Stdio::from(follower.try_clone()?);
        }
        if case.terminal.stdout {
            stdout = Stdio::from(follower.try_clone()?);
        }
    }
    started
        .stdin(stdin)
        .stdout(stdout)
        .stderr(destination(case.stderr)?);
    let spawned = started.spawn();
    drop(started);
    let mut child = spawned?;
    let reading = terminal.map(|leader| collect(File::from(leader)));
    let signal = case.signal.and_then(signal_by_number);
    if let (Some(signal), Some(hanging)) = (signal, hanging)
        && hanging.wait(seconds(case.timeout))
    {
        send_signal(&mut child, signal)?;
    }
    let input = (!case.terminal.stdin).then(|| case.stdin.clone());
    let (status, mut out, err) = communicate(&mut child, input, seconds(case.timeout))?;
    if let Some(reading) = reading {
        reading.wait(Some(seconds(case.timeout)));
        if case.terminal.stdout {
            out = reading.take();
        }
    }
    Ok((status, out, err))
}

fn open_later(bound: PathBuf, opened: PathBuf) -> JoinHandle<io::Result<()>> {
    std::thread::spawn(move || {
        clock::sleep(LATE_OPENING);
        std::fs::rename(bound, opened)
    })
}

fn sent_request_id(messages: &[String]) -> Option<String> {
    messages
        .iter()
        .filter_map(|message| json::parse(message).ok())
        .find(|frame| frame.get("type").and_then(Value::as_str) == Some("request"))?
        .get("request_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn set_request_id(values: &mut Values, id: String) {
    match values
        .iter_mut()
        .find(|(placeholder, _)| *placeholder == REQUEST_ID)
    {
        Some(slot) => slot.1 = id,
        None => values.push((REQUEST_ID, id)),
    }
}

pub fn values_on(outcome: &Outcome, connection: usize) -> Values {
    let mut values = outcome.values.clone();
    let sent = outcome
        .connections
        .get(connection)
        .and_then(|messages| sent_request_id(messages));
    if let Some(id) = sent {
        set_request_id(&mut values, id);
    }
    values
}

fn named_request_id(values: &Values) -> Option<&str> {
    values
        .iter()
        .find(|(placeholder, _)| *placeholder == REQUEST_ID)
        .map(|(_, concrete)| concrete.as_str())
}

fn with_only_a_generated_request_id(mut values: Values) -> Values {
    if !named_request_id(&values).is_some_and(is_generated_request_id) {
        set_request_id(&mut values, NO_REQUEST_ID.to_owned());
    }
    values
}

pub fn run(case: &Case, executable: &Path, skill_hash: &str) -> io::Result<Outcome> {
    let scratch = Scratch::new("betake-boundary-")?;
    let places = Places::under(scratch.path());
    std::fs::create_dir(&places.home)?;
    std::fs::create_dir(&places.files)?;
    for (path, fixture) in &case.files {
        make_fixture(&places.files, path, fixture)?;
    }
    let arguments = command(case, executable, &places)?;
    let (status, stdout, stderr, connections) = match case.socket {
        SocketMode::Listening | SocketMode::Late => {
            let late = case.socket == SocketMode::Late;
            let bound = if late {
                places.root.join(UNOPENED_SOCKET)
            } else {
                places.socket.clone()
            };
            let broker =
                FakeBroker::start(&bound, case.connections.clone(), seconds(case.timeout))?;
            let opening = late.then(|| open_later(bound, places.socket.clone()));
            let hanging = broker.hanging();
            let ran = run_binary(case, &arguments, &places, Some(&hanging));
            let opened = opening.map_or(Ok(Ok(())), JoinHandle::join);
            let connections = broker.finish();
            let (status, stdout, stderr) = ran?;
            opened.map_err(|_| io::Error::other("the late socket never opened"))??;
            (status, stdout, stderr, connections)
        }
        SocketMode::Refusing | SocketMode::Absent => {
            if case.socket == SocketMode::Refusing {
                refuse_at(&places.socket)?;
            }
            let (status, stdout, stderr) = run_binary(case, &arguments, &places, None)?;
            (status, stdout, stderr, Vec::new())
        }
    };
    let mut values: Values = vec![
        (SOCKET, places.socket.to_string_lossy().into_owned()),
        (FILES, places.files.to_string_lossy().into_owned()),
        (SKILL_HASH, skill_hash.to_owned()),
    ];
    let connections: Vec<Vec<String>> = connections
        .into_iter()
        .map(|messages| {
            messages
                .into_iter()
                .map(|message| match message {
                    Received::Payload(payload) => backslash_decode(&payload),
                    Received::Problem(problem) => problem,
                })
                .collect()
        })
        .collect();
    if let Some(named) = connections
        .iter()
        .find_map(|messages| sent_request_id(messages))
    {
        set_request_id(&mut values, named);
    }
    Ok(Outcome {
        exit: status,
        stdout,
        stderr,
        connections,
        values,
    })
}

pub fn is_generated_request_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    let hex = |byte: &u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => hex(byte),
        })
}

fn expanded(value: &Value, values: &Values) -> Value {
    match value {
        Value::Str(text) => {
            let mut text = text.clone();
            for (placeholder, concrete) in values {
                text = text.replace(placeholder, concrete);
            }
            Value::Str(text)
        }
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), expanded(item, values)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| expanded(item, values)).collect())
        }
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => value.clone(),
    }
}

fn expanded_stream(data: &[u8], values: &Values) -> Vec<u8> {
    let mut data = data.to_vec();
    for (placeholder, concrete) in values {
        data = replace_bytes(&data, placeholder.as_bytes(), concrete.as_bytes());
    }
    data
}

fn expected_frames(case: &Case, outcome: &Outcome) -> Vec<String> {
    let connections: Vec<Vec<String>> = case
        .connections
        .iter()
        .enumerate()
        .map(|(index, steps)| {
            let values = with_only_a_generated_request_id(values_on(outcome, index));
            steps
                .iter()
                .map(|step| {
                    step.receive.as_ref().map_or_else(
                        || "nothing recorded yet".to_owned(),
                        |receive| frame_text(&expanded(receive, &values)),
                    )
                })
                .collect()
        })
        .collect();
    received_lines(&connections)
}

pub fn recorded(text: &[u8], values: &Values) -> Vec<u8> {
    let mut ordered: Vec<&(&str, String)> = values.iter().collect();
    ordered.sort_by_key(|(_, concrete)| std::cmp::Reverse(concrete.chars().count()));
    let mut text = text.to_vec();
    for (placeholder, concrete) in ordered {
        if *placeholder != REQUEST_ID || is_generated_request_id(concrete) {
            text = replace_bytes(&text, concrete.as_bytes(), placeholder.as_bytes());
        }
    }
    text
}

fn shown_lines(data: &[u8]) -> Vec<String> {
    let text = backslash_decode(data);
    splitlines(&text)
        .into_iter()
        .map(|line| {
            let dumped = Value::text(line)
                .dump(Format::indented(0, false))
                .unwrap_or_default();
            let inner: String = {
                let mut characters = dumped.chars();
                characters.next();
                characters.next_back();
                characters.collect()
            };
            format!("{inner}\n")
        })
        .collect()
}

pub fn diff(
    part: &str,
    expected: &[String],
    actual: &[String],
    shown_lines: usize,
    lineterm: &str,
) -> String {
    let lines: Vec<String> = unified_diff(expected, actual, 1, lineterm)
        .into_iter()
        .skip(2)
        .map(|line| line.trim_end_matches('\n').to_owned())
        .collect();
    let hidden = lines.len().saturating_sub(shown_lines);
    let mut shown: Vec<String> = lines.into_iter().take(shown_lines).collect();
    if hidden > 0 {
        shown.push(format!("... {hidden} more diff lines"));
    }
    let mut all = vec![format!("{part} differs (- expected, + actual):")];
    all.extend(shown);
    all.join("\n")
}

pub fn differences(case: &Case, outcome: &Outcome) -> Vec<String> {
    let mut found = Vec::new();
    if outcome.exit != case.exit {
        found.push(format!(
            "exit: expected {}, got {}",
            case.exit, outcome.exit
        ));
    }
    let on_connections: Vec<Values> = (0..outcome.connections.len())
        .map(|connection| values_on(outcome, connection))
        .collect();
    let mut refused: Vec<&str> = std::iter::once(&outcome.values)
        .chain(&on_connections)
        .filter_map(named_request_id)
        .filter(|named| !is_generated_request_id(named))
        .collect();
    refused.dedup();
    found.extend(refused.into_iter().map(|named| {
        format!(
            "request id: {} is not a canonical UUIDv4",
            Text::from(named).repr()
        )
    }));
    let values = with_only_a_generated_request_id(outcome.values.clone());
    for stream in Stream::ALL {
        let expected = expanded_stream(&case.expected(stream), &values);
        let actual = outcome.stream(stream);
        if *actual != expected {
            found.push(diff(
                stream.name(),
                &shown_lines(&expected),
                &shown_lines(actual),
                SHOWN_DIFF_LINES,
                "\n",
            ));
        }
    }
    let expected_messages = expected_frames(case, outcome);
    let actual_messages = received_lines(&outcome.connections);
    if actual_messages != expected_messages {
        found.push(diff(
            "frames sent to the broker",
            &expected_messages,
            &actual_messages,
            SHOWN_DIFF_LINES,
            "\n",
        ));
    }
    found
}

pub fn failure(case: &Case, outcome: &Outcome, executable: &Path) -> Option<String> {
    let found = differences(case, outcome);
    if found.is_empty() {
        return None;
    }
    let pins = case.issue.map_or_else(String::new, |issue| {
        format!(" (it pins the Python bug in #{issue})")
    });
    let mut lines = vec![format!(
        "case {}{pins} fails on {}:",
        case.name,
        executable.display()
    )];
    lines.extend(found);
    Some(lines.join("\n"))
}
