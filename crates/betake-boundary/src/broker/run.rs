use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rustix::fs::Mode;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, bind, connect, socket};
use rustix::process::{Signal, umask};

use super::cases::{Case, PLACES, PlaceKind, Placed, Step};
use super::journal::{Query, full_row, read_rows};
use super::placeholders::{Bindings, Matched, match_template, shown_diff};
use super::vault::{MockVault, VAULT_VARIABLE, socket_in};
use crate::clock::{self, Deadline, seconds};
use crate::frames::{FrameReader, ReadError, encode, strerror, timed_out};
use crate::json::{self, Format, Text, Value, bytes_repr};
use crate::process::{Status, send_signal, signal_by_name, wait_for};
use crate::scratch::Scratch;

pub const BINARY_VARIABLE: &str = "BETAKE_BROKER_BIN";
pub const ADAPTER_VARIABLE: &str = "BETAKE_ADAPTER_COMMAND";
pub const FAKE_ADAPTER_VARIABLE: &str = "BETAKE_FAKE_ADAPTER_BIN";
const FAKE_ADAPTER: &str = "betake-fake-adapter";
const SYNC: &str = "sync";
const TIMES: &str = "times";
const CLOCK_FLAG: &str = "--controllable-clock";
const SEARCH_PATH: &str = "/usr/bin:/bin";
pub const ROOT: &str = "<root>";
pub const READY: Duration = Duration::from_secs(90);
const STOP: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_millis(200);
const POLL: Duration = Duration::from_millis(50);
const SOCKET_POLL: Duration = Duration::from_millis(10);
const LOG_TAIL_BYTES: usize = 3000;
const PLACED_MARK: &str = " placed";
const STUB_RELEASE: &str = "[App]\nVersion=1.0\nBuildID=1\n";
const STUB_LAYOUTS: [(&str, &str); 2] = [
    ("Contents/MacOS/firefox", "Contents/Resources"),
    ("firefox", ""),
];

#[derive(Debug, Clone)]
pub struct Places {
    pub root: PathBuf,
}

impl Places {
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }
    pub fn socket(&self) -> PathBuf {
        self.root.join("run/broker.sock")
    }
    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    pub fn browser(&self) -> PathBuf {
        self.root.join("browser")
    }
    pub fn adapter(&self) -> PathBuf {
        self.root.join("adapter")
    }
    pub fn vault(&self) -> PathBuf {
        self.root.join("vault")
    }
    pub fn log(&self) -> PathBuf {
        self.root.join("broker.log")
    }
    pub fn placed(&self) -> PathBuf {
        self.root.join("placed")
    }
}

pub fn fake_adapter() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os(FAKE_ADAPTER_VARIABLE).filter(|named| !named.is_empty()) {
        return Some(
            std::path::absolute(PathBuf::from(&named)).unwrap_or_else(|_| PathBuf::from(named)),
        );
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let candidates = [
        beside
            .as_ref()
            .map(|directory| directory.join(FAKE_ADAPTER)),
        beside
            .as_ref()
            .and_then(|directory| directory.parent())
            .map(|directory| directory.join(FAKE_ADAPTER)),
        std::env::current_dir()
            .ok()
            .map(|directory| directory.join("target/debug").join(FAKE_ADAPTER)),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|candidate| candidate.is_file())
}

pub fn substituted(value: &Value, root: &Path) -> Value {
    let root = root.to_string_lossy();
    map_strings(value, &|text| text.replace(ROOT, &root))
}

pub fn recorded(value: &Value, root: &Path) -> Value {
    let root = root.to_string_lossy();
    map_strings(value, &|text| text.replace(&root, ROOT))
}

fn map_strings(value: &Value, change: &dyn Fn(&Text) -> Text) -> Value {
    match value {
        Value::Str(text) => Value::Str(change(text)),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), map_strings(item, change)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| map_strings(item, change)).collect())
        }
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => value.clone(),
    }
}

pub fn environment(
    places: &Places,
    adapter: Option<&Path>,
    vault: bool,
    changes: &[(String, Option<String>)],
) -> Vec<(String, String)> {
    let shown = |path: PathBuf| path.to_string_lossy().into_owned();
    let mut built = vec![
        ("PATH".to_owned(), SEARCH_PATH.to_owned()),
        ("HOME".to_owned(), shown(places.home())),
        ("BETAKE_DATA_DIR".to_owned(), shown(places.data())),
        ("BETAKE_RUNTIME_DIR".to_owned(), shown(places.runtime())),
        ("BETAKE_SOCKET_PATH".to_owned(), shown(places.socket())),
        (
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR".to_owned(),
            shown(places.browser()),
        ),
    ];
    if let Some(adapter) = adapter {
        let command = Value::Array(vec![
            Value::text(&adapter.to_string_lossy()),
            Value::text("--launch-dir"),
            Value::text(&places.adapter().to_string_lossy()),
        ]);
        built.push((ADAPTER_VARIABLE.to_owned(), command.spaced()));
    }
    if vault {
        built.push((VAULT_VARIABLE.to_owned(), shown(socket_in(&places.vault()))));
    }
    for (name, value) in changes {
        let existing = built.iter().position(|(key, _)| key == name);
        match (value, existing) {
            (None, Some(index)) => {
                built.remove(index);
            }
            (None, None) => {}
            (Some(value), existing) => {
                let value = value.replace(ROOT, &places.root.to_string_lossy());
                match existing.and_then(|index| built.get_mut(index)) {
                    Some(slot) => slot.1 = value,
                    None => built.push((name.clone(), value)),
                }
            }
        }
    }
    built
}

fn launch_number(name: &str) -> Option<u64> {
    name.strip_prefix("asked-")?
        .strip_suffix(".jsonl")?
        .parse()
        .ok()
}

fn launches(directory: &Path) -> Vec<u64> {
    let mut numbers: Vec<u64> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| launch_number(&entry.file_name().to_string_lossy()))
        .collect();
    numbers.sort_unstable();
    numbers
}

pub fn running_launches(directory: &Path) -> Vec<u64> {
    launches(directory)
        .into_iter()
        .filter(|number| !directory.join(format!("ended-{number}")).exists())
        .collect()
}

fn unnumbered(message: &Value) -> Value {
    Value::Object(
        message
            .entries()
            .into_iter()
            .flatten()
            .filter(|(key, _)| key != "request_id" && key != TIMES)
            .cloned()
            .collect(),
    )
}

fn runs(messages: Vec<Value>) -> Vec<Value> {
    let mut runs: Vec<Value> = Vec::new();
    for message in messages {
        let repeats = message.get("type").and_then(Value::as_str) == Some("request")
            && runs
                .last()
                .is_some_and(|last| unnumbered(last).equals(&unnumbered(&message)));
        if repeats && let Some(Value::Object(last)) = runs.last_mut() {
            let times = last
                .iter()
                .find(|(key, _)| key == TIMES)
                .and_then(|(_, times)| times.as_int())
                .unwrap_or(1);
            Value::insert(last, TIMES, Value::int(times + 1));
        } else {
            runs.push(message);
        }
    }
    runs
}

pub fn asked(directory: &Path) -> Result<Value, String> {
    let mut all = Vec::new();
    for number in launches(directory) {
        let path = directory.join(format!("asked-{number}.jsonl"));
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut messages = Vec::new();
        let mut numbers: Vec<(Value, i128)> = Vec::new();
        for line in json::splitlines(&text) {
            let entry =
                json::parse(line).map_err(|error| format!("{}: {error}", path.display()))?;
            let Some(Value::Object(mut message)) = entry.get("received").cloned() else {
                continue;
            };
            let kind = message
                .iter()
                .find(|(key, _)| key == "type")
                .and_then(|(_, kind)| kind.as_str().map(str::to_owned));
            let named = message
                .iter()
                .find(|(key, _)| key == "request_id")
                .map_or(Value::Null, |(_, id)| id.clone());
            match kind.as_deref() {
                Some("request") => {
                    let operation = message
                        .iter()
                        .find(|(key, _)| key == "operation")
                        .and_then(|(_, operation)| operation.as_str());
                    if operation == Some(SYNC) {
                        continue;
                    }
                    let next = i128::try_from(numbers.len()).unwrap_or(0) + 1;
                    let assigned = match numbers
                        .iter_mut()
                        .find(|(id, _)| id.hashable() && id.equals(&named))
                    {
                        Some((_, assigned)) => {
                            *assigned = next;
                            *assigned
                        }
                        None => {
                            numbers.push((named, next));
                            next
                        }
                    };
                    Value::insert(&mut message, "request_id", Value::int(assigned));
                }
                Some("cancel") => {
                    let assigned = numbers
                        .iter()
                        .find(|(id, _)| id.hashable() && id.equals(&named))
                        .map_or(0, |(_, assigned)| *assigned);
                    Value::insert(&mut message, "request_id", Value::int(assigned));
                }
                _ => {}
            }
            if let Some(attachments) = entry
                .get("attachments_hex")
                .filter(|attachments| attachments.items().is_some_and(|items| !items.is_empty()))
            {
                Value::insert(&mut message, "attachments_hex", attachments.clone());
            }
            messages.push(Value::Object(message));
        }
        all.push(Value::Array(runs(messages)));
    }
    Ok(Value::Array(all))
}

pub fn arguments(case: &Case, executable: &Path) -> Vec<OsString> {
    let mut built = vec![executable.as_os_str().to_owned()];
    if case.clock {
        built.push(OsString::from(CLOCK_FLAG));
    }
    built.extend(case.arguments.iter().map(OsString::from));
    built
}

fn make_stub_browser(directory: &Path) -> io::Result<()> {
    for (executable, resources) in STUB_LAYOUTS {
        let executable = directory.join(executable);
        if let Some(parent) = executable.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&executable, b"")?;
        let resources = directory.join(resources);
        std::fs::create_dir_all(&resources)?;
        std::fs::write(resources.join("application.ini"), STUB_RELEASE)?;
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

fn parents(root: &Path, target: &Path) -> io::Result<()> {
    let relative = target.strip_prefix(root).unwrap_or(target);
    let mut built = root.to_path_buf();
    let components: Vec<_> = relative.components().collect();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        built.push(component);
        if !built.exists() {
            std::fs::create_dir(&built)?;
            set_mode(&built, 0o700)?;
        }
    }
    Ok(())
}

fn unix_socket() -> io::Result<OwnedFd> {
    let made = socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    fcntl_setfd(&made, FdFlags::CLOEXEC)?;
    Ok(made)
}

pub fn place(root: &Path, path: &str, placed: &Placed) -> io::Result<Option<UnixListener>> {
    let target = root.join(path);
    parents(root, &target)?;
    let mut held = None;
    match placed.kind {
        PlaceKind::Directory => std::fs::create_dir(&target)?,
        PlaceKind::File => std::fs::write(&target, &placed.text)?,
        PlaceKind::DeadSocket => {
            let bound = unix_socket()?;
            bind(&bound, &SocketAddrUnix::new(&target)?)?;
        }
        PlaceKind::LiveSocket => held = Some(UnixListener::bind(&target)?),
    }
    set_mode(&target, placed.mode)?;
    Ok(held)
}

type Identity = (u64, u64);

fn identity(path: &Path) -> io::Result<Identity> {
    let found = std::fs::symlink_metadata(path)?;
    Ok((found.dev(), found.ino()))
}

fn keep(places: &Places, number: usize, path: &str, placed: &Placed) -> io::Result<Identity> {
    let target = places.root.join(path);
    if placed.kind != PlaceKind::Directory {
        match std::fs::DirBuilder::new()
            .mode(0o700)
            .create(places.placed())
        {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            Ok(()) | Err(_) => {}
        }
        std::fs::hard_link(&target, places.placed().join(number.to_string()))?;
    }
    identity(&target)
}

fn kind_of(file_type: std::fs::FileType) -> &'static str {
    if file_type.is_dir() {
        "directory"
    } else if file_type.is_file() {
        "file"
    } else if file_type.is_socket() {
        "socket"
    } else if file_type.is_symlink() {
        "symlink"
    } else {
        "other"
    }
}

fn walk(path: &Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for entry in entries {
        found.push(entry.clone());
        if std::fs::symlink_metadata(&entry).is_ok_and(|metadata| metadata.is_dir()) {
            walk(&entry, found);
        }
    }
}

pub fn tree(root: &Path, placed: &[(String, Identity)]) -> Vec<(String, String)> {
    let mut found = BTreeMap::new();
    for top in PLACES {
        let start = root.join(top);
        if !start.exists() {
            continue;
        }
        let mut paths = vec![start.clone()];
        walk(&start, &mut paths);
        for path in paths {
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let name = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let here = (metadata.dev(), metadata.ino());
            let mark = if placed.iter().any(|(placed_name, placed_identity)| {
                *placed_name == name && *placed_identity == here
            }) {
                PLACED_MARK
            } else {
                ""
            };
            found.insert(
                name,
                format!(
                    "{} {:04o}{mark}",
                    kind_of(metadata.file_type()),
                    metadata.mode() & 0o7777
                ),
            );
        }
    }
    found.into_iter().collect()
}

pub fn tree_value(tree: &[(String, String)]) -> Value {
    Value::Object(
        tree.iter()
            .map(|(path, entry)| (path.clone(), Value::text(entry)))
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenKind {
    Frame,
    Closed,
    TimedOut,
    Error,
}

impl SeenKind {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Closed => "closed",
            Self::TimedOut => "timed out",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub kind: SeenKind,
    pub text: String,
}

impl Seen {
    const fn bare(kind: SeenKind) -> Self {
        Self {
            kind,
            text: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Observation {
    Nothing,
    Problem(String),
    Seen(Seen),
    Rows(Value),
    Tree(Vec<(String, String)>),
    Asked(Value),
    Vault(Value),
    Status(Status),
    Output(String),
}

impl Observation {
    pub fn shown(&self) -> String {
        match self {
            Self::Nothing => "None".to_owned(),
            Self::Problem(text) | Self::Output(text) => text.clone(),
            Self::Seen(seen) => format!(
                "Seen(kind={}, text={})",
                Text::from(seen.kind.name()).repr(),
                Text::from(seen.text.as_str()).repr()
            ),
            Self::Rows(value) | Self::Asked(value) | Self::Vault(value) => value.repr(),
            Self::Tree(tree) => tree_value(tree).repr(),
            Self::Status(status) => status.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub root: PathBuf,
    pub observations: Vec<Observation>,
    pub exited: Option<Status>,
    pub stopped: Option<Status>,
    pub problem: Option<String>,
    pub log: String,
}

struct Connection {
    stream: UnixStream,
    reader: FrameReader<UnixStream>,
    lines: bool,
}

fn read_line(stream: &mut UnixStream) -> Result<Option<Vec<u8>>, io::Error> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) if line.is_empty() => return Ok(None),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(_) if byte == *b"\n" => return Ok(Some(line)),
            Ok(_) => line.extend_from_slice(&byte),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

struct Conversation<'a> {
    case: &'a Case,
    places: &'a Places,
    process: &'a mut Child,
    placed: &'a [(String, Identity)],
    vault: Option<&'a MockVault>,
    connections: Vec<(String, Connection)>,
    exited: bool,
}

impl Conversation<'_> {
    fn close(&mut self) {
        self.connections.clear();
    }

    fn connection(
        &mut self,
        name: &str,
        socket: Option<&str>,
        lines: bool,
    ) -> io::Result<&mut Connection> {
        if !self.connections.iter().any(|(open, _)| open == name) {
            let made = unix_socket()?;
            let stream = UnixStream::from(made);
            let timeout = seconds(self.case.timeout);
            stream.set_read_timeout(Some(timeout))?;
            stream.set_write_timeout(Some(timeout))?;
            let reader = FrameReader::new(stream.try_clone()?);
            let path = socket.map_or_else(
                || self.places.socket(),
                |socket| self.places.root.join(socket),
            );
            let connected = connect(&stream, &SocketAddrUnix::new(path)?);
            self.connections.push((
                name.to_owned(),
                Connection {
                    stream,
                    reader,
                    lines,
                },
            ));
            connected?;
        }
        self.connections
            .iter_mut()
            .find(|(open, _)| open == name)
            .map(|(_, connection)| connection)
            .ok_or_else(|| io::Error::other("the connection vanished"))
    }

    fn read(&mut self, name: &str) -> Seen {
        let Some((_, connection)) = self.connections.iter_mut().find(|(open, _)| open == name)
        else {
            return Seen {
                kind: SeenKind::Error,
                text: format!("connection {name} was never opened"),
            };
        };
        let read = if connection.lines {
            read_line(&mut connection.stream).map_err(ReadError::Io)
        } else {
            connection.reader.read()
        };
        let payload = match read {
            Ok(Some(payload)) => payload,
            Ok(None) => return Seen::bare(SeenKind::Closed),
            Err(ReadError::Io(error)) if timed_out(&error) => {
                return Seen::bare(SeenKind::TimedOut);
            }
            Err(ReadError::Frame(error)) => {
                return Seen {
                    kind: SeenKind::Error,
                    text: format!("invalid frame: {error}"),
                };
            }
            Err(ReadError::Io(error)) => {
                return Seen {
                    kind: SeenKind::Error,
                    text: format!("connection failed: {}", strerror(&error)),
                };
            }
        };
        match String::from_utf8(payload) {
            Ok(text) => Seen {
                kind: SeenKind::Frame,
                text,
            },
            Err(error) => Seen {
                kind: SeenKind::Error,
                text: format!("frame is not UTF-8: {}", bytes_repr(error.as_bytes())),
            },
        }
    }

    fn send(
        &mut self,
        name: &str,
        frame: &Value,
        socket: Option<&str>,
        lines: bool,
    ) -> Observation {
        let message = substituted(frame, &self.places.root);
        let encoded = if lines {
            message
                .dump(Format::COMPACT_FINITE)
                .map(|text| format!("{text}\n").into_bytes())
                .map_err(|error| io::Error::other(error.to_string()))
        } else {
            encode(&message).map_err(|error| io::Error::other(error.to_string()))
        };
        let sent = encoded.and_then(|encoded| {
            let connection = self.connection(name, socket, lines)?;
            connection.stream.write_all(&encoded)
        });
        match sent {
            Ok(()) => Observation::Nothing,
            Err(error) if timed_out(&error) => {
                Observation::Problem(format!("could not send on {name}: timed out"))
            }
            Err(error) => {
                Observation::Problem(format!("could not send on {name}: {}", strerror(&error)))
            }
        }
    }

    fn step(&mut self, step: &Step) -> io::Result<Observation> {
        Ok(match step {
            Step::Send {
                connection,
                frame,
                line,
                socket,
            } => self.send(connection, frame, socket.as_deref(), *line),
            Step::Receive { connection, .. } | Step::Closed { connection } => {
                Observation::Seen(self.read(connection))
            }
            Step::HangUp { connection } => match self
                .connections
                .iter()
                .position(|(open, _)| open == connection)
            {
                None => Observation::Problem(format!("connection {connection} is not open")),
                Some(index) => {
                    drop(self.connections.remove(index));
                    Observation::Nothing
                }
            },
            Step::Journal { query, .. } => {
                let settled = self.process.try_wait()?.is_some();
                match read_rows(&self.places.root, *query, settled) {
                    Ok(rows) => Observation::Rows(Value::Array(rows)),
                    Err(error) => Observation::Problem(error.to_string()),
                }
            }
            Step::Files { .. } => Observation::Tree(tree(&self.places.root, self.placed)),
            Step::Adapter { .. } => {
                let deadline = Deadline::after(seconds(self.case.timeout));
                loop {
                    let running = running_launches(&self.places.adapter());
                    if running.is_empty() {
                        break;
                    }
                    if deadline.passed() {
                        let shown: Vec<String> = running.iter().map(u64::to_string).collect();
                        return Ok(Observation::Problem(format!(
                            "adapter launches [{}] outlived the broker",
                            shown.join(", ")
                        )));
                    }
                    clock::sleep(POLL);
                }
                match asked(&self.places.adapter()) {
                    Ok(asked) => Observation::Asked(asked),
                    Err(problem) => Observation::Problem(problem),
                }
            }
            Step::Vault { .. } => match self.vault {
                Some(vault) => Observation::Vault(vault.asked()),
                None => Observation::Problem("the case scripts no vault".to_owned()),
            },
            Step::Signal { name } => {
                if self.process.try_wait()?.is_some() {
                    Observation::Problem("the broker had already exited".to_owned())
                } else {
                    let signal = signal_by_name(name).unwrap_or(Signal::TERM);
                    send_signal(self.process, signal)?;
                    Observation::Nothing
                }
            }
            Step::Exit { .. } => match wait_for(self.process, seconds(self.case.timeout))? {
                None => Observation::Status(Status::Text("timed out".to_owned())),
                Some(status) => {
                    self.exited = true;
                    Observation::Status(Status::of(status))
                }
            },
            Step::Output { .. } => {
                let text =
                    String::from_utf8_lossy(&std::fs::read(self.places.log()).unwrap_or_default())
                        .into_owned();
                Observation::Output(
                    text.replace(&self.places.root.to_string_lossy().into_owned(), ROOT),
                )
            }
        })
    }
}

fn ended_probe(path: &Path) -> Option<UnixStream> {
    let probe = UnixStream::connect(path).ok()?;
    probe.shutdown(Shutdown::Write).ok()?;
    probe.set_read_timeout(Some(POLL)).ok()?;
    Some(probe)
}

fn readiness(
    path: &Path,
    process: &mut Child,
    deadline: Deadline,
    ready: Duration,
) -> io::Result<Option<String>> {
    let mut probe: Option<UnixStream> = None;
    while process.try_wait()?.is_none() {
        if deadline.passed() {
            return Ok(Some(format!(
                "the broker did not close an ended connection within {} s",
                json::float_repr(ready.as_secs_f64()).trim_end_matches(".0")
            )));
        }
        let Some(open) = probe.as_mut() else {
            probe = ended_probe(path);
            if probe.is_none() {
                clock::sleep(SOCKET_POLL);
            }
            continue;
        };
        let mut received = [0; 1];
        match open.read(&mut received) {
            Ok(0) => return Ok(None),
            Ok(_) => {
                return Ok(Some(
                    "the broker answered a connection that sent no hello instead of closing it"
                        .to_owned(),
                ));
            }
            Err(error) if timed_out(&error) => {}
            Err(_) => probe = None,
        }
    }
    Ok(None)
}

fn stop(process: &mut Child) -> io::Result<Status> {
    if let Some(status) = process.try_wait()? {
        return Ok(Status::of(status));
    }
    send_signal(process, Signal::TERM)?;
    if let Some(status) = wait_for(process, STOP)? {
        return Ok(Status::of(status));
    }
    process.kill()?;
    process.wait()?;
    Ok(Status::Text(format!(
        "still running {} s after SIGTERM, so killed",
        STOP.as_secs()
    )))
}

fn tail(path: &Path) -> String {
    let data = std::fs::read(path).unwrap_or_default();
    let start = data.len().saturating_sub(LOG_TAIL_BYTES);
    String::from_utf8_lossy(data.get(start..).unwrap_or_default()).into_owned()
}

pub struct Launch<'a> {
    pub executable: &'a Path,
    pub fake_adapter: Option<&'a Path>,
    pub ready: Duration,
}

pub fn run(case: &Case, launch: &Launch<'_>) -> io::Result<Outcome> {
    umask(Mode::WGRP | Mode::WOTH);
    let scratch = Scratch::new("bbr-")?;
    let places = Places {
        root: scratch.path().to_path_buf(),
    };
    let mut outcome = Outcome {
        root: places.root.clone(),
        observations: Vec::new(),
        exited: None,
        stopped: None,
        problem: None,
        log: String::new(),
    };
    let mut held = Vec::new();
    let mut placed = Vec::new();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(places.home())?;
    make_stub_browser(&places.browser())?;
    let adapter = if case.adapter.is_empty() {
        None
    } else {
        let program = launch.fake_adapter.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{FAKE_ADAPTER} is not built; run cargo build --locked --bin {FAKE_ADAPTER}, or set {FAKE_ADAPTER_VARIABLE} to it"),
            )
        })?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(places.adapter())?;
        for (number, script) in case.adapter.iter().enumerate() {
            let script = substituted(script, &places.root)
                .dump(Format::SPACED)
                .unwrap_or_default();
            std::fs::write(
                places.adapter().join(format!("script-{}.json", number + 1)),
                script,
            )?;
        }
        Some(program)
    };
    let vault = match &case.vault {
        Some(script) => Some(MockVault::start(
            &places.vault(),
            &substituted(script, &places.root),
        )?),
        None => None,
    };
    for (number, (path, entry)) in case.place.iter().enumerate() {
        if let Some(listener) = place(&places.root, path, entry)? {
            held.push(listener);
        }
        placed.push((path.clone(), keep(&places, number, path, entry)?));
    }
    let log = File::create(places.log())?;
    let mut started = Command::new(launch.executable);
    started
        .args(arguments(case, launch.executable).iter().skip(1))
        .env_clear()
        .envs(environment(
            &places,
            adapter,
            vault.is_some(),
            &case.environment,
        ))
        .current_dir(&places.root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    let spawned = started.spawn();
    drop(started);
    let mut process = spawned?;
    let conversed = converse(
        case,
        &places,
        &mut process,
        &placed,
        vault.as_ref(),
        launch,
        &mut outcome,
    );
    let stopped = stop(&mut process);
    drop(held);
    drop(vault);
    outcome.log = tail(&places.log());
    conversed?;
    stopped?;
    Ok(outcome)
}

fn converse(
    case: &Case,
    places: &Places,
    process: &mut Child,
    placed: &[(String, Identity)],
    vault: Option<&MockVault>,
    launch: &Launch<'_>,
    outcome: &mut Outcome,
) -> io::Result<()> {
    outcome.problem = readiness(
        &places.socket(),
        process,
        Deadline::after(launch.ready),
        launch.ready,
    )?;
    if outcome.problem.is_some() {
        return Ok(());
    }
    let mut conversation = Conversation {
        case,
        places,
        process,
        placed,
        vault,
        connections: Vec::new(),
        exited: false,
    };
    for step in &case.steps {
        let observed = conversation.step(step)?;
        outcome.observations.push(observed);
    }
    conversation.close();
    let exited = conversation.exited;
    match wait_for(process, SETTLE)? {
        None => outcome.stopped = Some(stop(process)?),
        Some(status) if !exited => outcome.exited = Some(Status::of(status)),
        Some(_) => {}
    }
    Ok(())
}

fn frame_text(value: &Value) -> String {
    value.dump(Format::COMPACT_FINITE).unwrap_or_default()
}

fn parsed(text: &str) -> Value {
    json::parse(text).unwrap_or_else(|_| Value::text(text))
}

fn frame_problems(
    at: &str,
    expected: &Value,
    seen: &Seen,
    root: &Path,
    bindings: &mut Bindings,
) -> Vec<String> {
    if seen.kind != SeenKind::Frame {
        let detail = if seen.text.is_empty() {
            String::new()
        } else {
            format!(": {}", seen.text)
        };
        return vec![format!(
            "{at}: expected a frame, got {}{detail}",
            seen.kind.name()
        )];
    }
    let template = frame_text(&substituted(expected, root));
    match match_template(&template, &seen.text, bindings) {
        Matched::Differs => vec![shown_diff(at, expected, &parsed(&seen.text))],
        Matched::Problems(problems) => problems
            .into_iter()
            .map(|problem| format!("{at}: {problem}"))
            .collect(),
    }
}

fn rows_problems(
    at: &str,
    query: Query,
    rows: &[Value],
    seen: &Observation,
    root: &Path,
    bindings: &mut Bindings,
) -> Vec<String> {
    let Observation::Rows(Value::Array(actual)) = seen else {
        return vec![format!("{at}: {}", seen.shown())];
    };
    let expected: Vec<Value> = rows
        .iter()
        .map(|row| full_row(query, &substituted(row, root)))
        .collect();
    if expected.len() != actual.len() {
        return vec![shown_diff(
            &format!("{at} rows"),
            &Value::Array(expected),
            &Value::Array(actual.clone()),
        )];
    }
    let mut problems = Vec::new();
    for (number, (wanted, got)) in expected.iter().zip(actual).enumerate() {
        match match_template(&frame_text(wanted), &frame_text(got), bindings) {
            Matched::Differs => {
                problems.push(shown_diff(&format!("{at} row {}", number + 1), wanted, got))
            }
            Matched::Problems(found) => problems.extend(
                found
                    .into_iter()
                    .map(|problem| format!("{at} row {}: {problem}", number + 1)),
            ),
        }
    }
    problems
}

fn asked_problems(
    at: &str,
    launches: &Value,
    seen: &Observation,
    root: &Path,
    bindings: &mut Bindings,
) -> Vec<String> {
    let (Observation::Asked(seen) | Observation::Vault(seen)) = seen else {
        return vec![format!("{at}: {}", seen.shown())];
    };
    let expected = substituted(launches, root);
    match match_template(&frame_text(&expected), &frame_text(seen), bindings) {
        Matched::Differs => vec![shown_diff(
            at,
            &recorded(&expected, root),
            &recorded(seen, root),
        )],
        Matched::Problems(found) => found
            .into_iter()
            .map(|problem| format!("{at}: {problem}"))
            .collect(),
    }
}

fn same_tree(expected: &[(String, String)], seen: &Observation) -> bool {
    let Observation::Tree(seen) = seen else {
        return false;
    };
    let expected: BTreeMap<&String, &String> =
        expected.iter().map(|(path, entry)| (path, entry)).collect();
    let seen: BTreeMap<&String, &String> = seen.iter().map(|(path, entry)| (path, entry)).collect();
    expected == seen
}

pub fn differences(case: &Case, outcome: &Outcome) -> Vec<String> {
    if let Some(problem) = &outcome.problem {
        return vec![problem.clone()];
    }
    let mut found = Vec::new();
    let mut bindings = Bindings::default();
    let mut open = std::collections::BTreeSet::new();
    let nothing_or = |at: &str, seen: &Observation, found: &mut Vec<String>| {
        if !matches!(seen, Observation::Nothing) {
            found.push(format!("{at}: {}", seen.shown()));
        }
    };
    for (number, (step, seen)) in case.steps.iter().zip(&outcome.observations).enumerate() {
        let at = format!("steps[{number}] {}", step.kind());
        match step {
            Step::Send { connection, .. } => {
                open.insert(connection.clone());
                nothing_or(&at, seen, &mut found);
            }
            Step::Receive { frame: None, .. }
            | Step::Journal { rows: None, .. }
            | Step::Files { tree: None }
            | Step::Adapter { launches: None }
            | Step::Vault { asked: None }
            | Step::Exit { status: None }
            | Step::Output { text: None } => found.push(format!("{at} is not recorded yet")),
            Step::Receive {
                frame: Some(frame), ..
            } => {
                if let Observation::Seen(seen) = seen {
                    found.extend(frame_problems(
                        &at,
                        frame,
                        seen,
                        &outcome.root,
                        &mut bindings,
                    ));
                } else {
                    found.push(format!("{at}: {}", seen.shown()));
                }
            }
            Step::Closed { connection } => {
                open.remove(connection);
                if let Observation::Seen(observed) = seen
                    && observed.kind != SeenKind::Closed
                {
                    found.push(
                        format!(
                            "{at}: expected the broker to close {connection}, got {} {}",
                            observed.kind.name(),
                            observed.text
                        )
                        .trim_end()
                        .to_owned(),
                    );
                }
            }
            Step::HangUp { connection } => {
                open.remove(connection);
                nothing_or(&at, seen, &mut found);
            }
            Step::Journal {
                query,
                rows: Some(rows),
            } => found.extend(rows_problems(
                &at,
                *query,
                rows,
                seen,
                &outcome.root,
                &mut bindings,
            )),
            Step::Files {
                tree: Some(expected),
            } => {
                if !same_tree(expected, seen) {
                    let actual = if let Observation::Tree(tree) = seen {
                        tree_value(tree)
                    } else {
                        Value::text(&seen.shown())
                    };
                    found.push(shown_diff(&at, &tree_value(expected), &actual));
                }
            }
            Step::Adapter {
                launches: Some(launches),
            } => found.extend(asked_problems(
                &at,
                launches,
                seen,
                &outcome.root,
                &mut bindings,
            )),
            Step::Vault { asked: Some(asked) } => found.extend(asked_problems(
                &at,
                asked,
                seen,
                &outcome.root,
                &mut bindings,
            )),
            Step::Signal { .. } => nothing_or(&at, seen, &mut found),
            Step::Exit {
                status: Some(status),
            } => {
                let same = matches!(seen, Observation::Status(observed) if observed == status);
                if !same {
                    found.push(format!("{at}: expected {status}, got {}", seen.shown()));
                }
            }
            Step::Output { text: Some(text) } => {
                let same = matches!(seen, Observation::Output(printed) if printed == text);
                if !same {
                    let actual = if let Observation::Output(printed) = seen {
                        Value::text(printed)
                    } else {
                        Value::text(&seen.shown())
                    };
                    found.push(shown_diff(&at, &Value::text(text), &actual));
                }
            }
        }
    }
    found.extend(open.iter().map(|name| {
        format!("connection {name} was left open; end it with a closed or hang_up step")
    }));
    found.extend(bindings.repeated_uuids());
    if let Some(exited) = &outcome.exited {
        found.push(format!(
            "the broker exited with {exited} before the runner stopped it, and no exit step expects it"
        ));
    }
    if let Some(stopped) = outcome
        .stopped
        .as_ref()
        .filter(|stopped| **stopped != Status::Code(0))
    {
        found.push(format!(
            "the broker ended with {stopped} when the runner stopped it after the last step"
        ));
    }
    found
}

pub fn failure(case: &Case, outcome: &Outcome, executable: &Path) -> Option<String> {
    let found = differences(case, outcome);
    if found.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "case {} fails on {}:",
        case.name,
        executable.display()
    )];
    lines.extend(found);
    if !outcome.log.is_empty() {
        lines.push("the broker's output ended with:".to_owned());
        lines.push(outcome.log.trim_end().to_owned());
    }
    Some(lines.join("\n"))
}
