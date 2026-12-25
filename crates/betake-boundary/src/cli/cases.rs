use std::path::{Path, PathBuf};

use crate::clock::Day;
use crate::json::{self, Format, Text, Value};
use crate::process::Status;
use crate::{CaseError, Repository, py_list};

pub const CASE_FILE: &str = "case.json";
pub const TIMED_OUT: &str = "timed out";
const DEFAULT_TIMEOUT_SECONDS: f64 = 10.0;
const MAX_TIMEOUT_SECONDS: f64 = 60.0;
const CASE_KEYS: [&str; 15] = [
    "args",
    "name",
    "alone",
    "env",
    "stdin",
    "streams",
    "files",
    "socket",
    "connections",
    "timeout",
    "exit",
    "from",
    "issue",
    "terminal",
    "signal",
];
const STEP_KEYS: [&str; 4] = ["receive", "send", "chunks", "hang"];
const FILE_KEYS: [&str; 5] = ["text", "bytes", "size", "kind", "symlink"];
const CASE_FILES: [&str; 7] = [
    CASE_FILE,
    "stdout",
    "stderr",
    "stdout.darwin",
    "stdout.linux",
    "stderr.darwin",
    "stderr.linux",
];
const DATED_ZONE: &str = "UTC";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    pub const ALL: [Self; 2] = [Self::Stdout, Self::Stderr];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    Pipe,
    Devnull,
    Closed,
    Broken,
}

impl StreamMode {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "pipe" => Self::Pipe,
            "devnull" => Self::Devnull,
            "closed" => Self::Closed,
            "broken" => Self::Broken,
            _ => return None,
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Pipe => "pipe",
            Self::Devnull => "devnull",
            Self::Closed => "closed",
            Self::Broken => "broken",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketMode {
    Listening,
    Late,
    Absent,
    Refusing,
}

impl SocketMode {
    const fn answers(self) -> bool {
        match self {
            Self::Listening | Self::Late => true,
            Self::Absent | Self::Refusing => false,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Reply {
    Raw(Vec<u8>),
    Message(Value),
}

#[derive(Debug, Clone)]
pub struct Step {
    pub receive: Option<Value>,
    pub send: Vec<Reply>,
    pub chunks: Vec<usize>,
    pub hang: bool,
}

#[derive(Debug, Clone)]
pub enum Fixture {
    Text(Text),
    Data(Vec<u8>),
    Size(u64),
    Directory,
    Fifo,
    Symlink(Text),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Terminal {
    pub stdin: bool,
    pub stdout: bool,
}

impl Terminal {
    pub const fn any(self) -> bool {
        self.stdin || self.stdout
    }
}

#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub directory: PathBuf,
    pub args: Vec<Text>,
    pub program: Option<String>,
    pub alone: bool,
    pub env: Vec<(String, Option<Text>)>,
    pub stdin: Vec<u8>,
    pub stdout: StreamMode,
    pub stderr: StreamMode,
    pub files: Vec<(String, Fixture)>,
    pub socket: SocketMode,
    pub connections: Vec<Vec<Step>>,
    pub timeout: f64,
    pub exit: Status,
    pub runs_from: Option<Day>,
    pub issue: Option<i128>,
    pub terminal: Terminal,
    pub signal: Option<i32>,
}

impl Case {
    pub const fn mode(&self, stream: Stream) -> StreamMode {
        match stream {
            Stream::Stdout => self.stdout,
            Stream::Stderr => self.stderr,
        }
    }

    pub fn stream_path(&self, stream: Stream) -> PathBuf {
        let specific = self.directory.join(format!(
            "{}.{}",
            stream.name(),
            std::env::consts::OS.replace("macos", "darwin")
        ));
        if specific.exists() {
            specific
        } else {
            self.directory.join(stream.name())
        }
    }

    pub fn waits_until(&self, today: Day) -> Option<Day> {
        self.runs_from.filter(|day| today < *day)
    }

    pub fn expected(&self, stream: Stream) -> Vec<u8> {
        std::fs::read(self.stream_path(stream)).unwrap_or_default()
    }

    pub fn env_value(&self, name: &str) -> Option<&Text> {
        self.env
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.as_ref())
    }
}

pub fn case_names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join(CASE_FILE).is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

pub fn canonical(data: &Value) -> String {
    let mut text = data.dump(Format::indented(2, false)).unwrap_or_default();
    text.push('\n');
    text
}

pub fn frame_text(message: &Value) -> String {
    message.compact()
}

pub fn comparable(text: &str) -> String {
    match json::parse(text) {
        Err(_) => text.to_owned(),
        Ok(message) if message.entries().is_some() && frame_text(&message) == text => {
            text.to_owned()
        }
        Ok(_) => format!("not compact ASCII JSON: {text}"),
    }
}

pub fn received_lines(connections: &[Vec<String>]) -> Vec<String> {
    connections
        .iter()
        .enumerate()
        .flat_map(|(index, messages)| {
            messages
                .iter()
                .map(move |message| format!("connection {}: {}\n", index + 1, comparable(message)))
        })
        .collect()
}

pub fn read_case(repository: &Repository, where_: &Path) -> Result<Value, CaseError> {
    let shown = repository.relative(where_);
    let text = std::fs::read(where_).map_err(|error| CaseError::invalid(&shown, error))?;
    let text = String::from_utf8(text).map_err(|error| CaseError::invalid(&shown, error))?;
    json::parse(&text).map_err(|error| CaseError::invalid(&shown, error))
}

struct Reader {
    at: String,
}

impl Reader {
    fn require(&self, condition: bool, problem: impl Into<String>) -> Result<(), CaseError> {
        if condition {
            Ok(())
        } else {
            Err(CaseError::invalid(&self.at, problem.into()))
        }
    }

    fn mapping<'v>(
        &self,
        value: Option<&'v Value>,
        label: &str,
    ) -> Result<&'v [(String, Value)], CaseError> {
        match value.and_then(Value::entries) {
            Some(entries) => Ok(entries),
            None => Err(CaseError::invalid(
                &self.at,
                format!("{label} must be an object"),
            )),
        }
    }

    fn known(
        &self,
        fields: &[(String, Value)],
        keys: &[&str],
        label: &str,
    ) -> Result<(), CaseError> {
        let mut unknown: Vec<String> = fields
            .iter()
            .map(|(key, _)| key.clone())
            .filter(|key| !keys.contains(&key.as_str()))
            .collect();
        unknown.sort();
        self.require(
            unknown.is_empty(),
            format!("{label} has unknown keys {}", py_list(&unknown)),
        )
    }

    fn day(&self, value: Option<&Value>, label: &str) -> Result<Option<Day>, CaseError> {
        let Some(value) = value.filter(|value| !matches!(value, Value::Null)) else {
            return Ok(None);
        };
        let day = value.as_str().and_then(Day::parse);
        self.require(
            day.is_some(),
            format!("{label} must be a date such as 2026-11-26"),
        )?;
        Ok(day)
    }

    fn raw(&self, text: &Text, label: &str) -> Result<Vec<u8>, CaseError> {
        text.latin1().ok_or_else(|| {
            CaseError::invalid(&self.at, format!("{label} holds a character above \\u00ff"))
        })
    }

    fn step(&self, value: &Value, label: &str) -> Result<Step, CaseError> {
        let fields = self.mapping(Some(value), label)?;
        self.known(fields, &STEP_KEYS, label)?;
        let receive = value
            .get("receive")
            .filter(|receive| !matches!(receive, Value::Null));
        if let Some(receive) = receive {
            self.mapping(Some(receive), &format!("{label}.receive"))?;
        }
        let empty = Vec::new();
        let send = match value.get("send") {
            None => &empty,
            Some(send) => send.items().ok_or_else(|| {
                CaseError::invalid(&self.at, format!("{label}.send must be a list"))
            })?,
        };
        let mut replies = Vec::new();
        for (number, item) in send.iter().enumerate() {
            let item_label = format!("{label}.send[{number}]");
            replies.push(if let Value::Str(text) = item {
                Reply::Raw(self.raw(text, &item_label)?)
            } else {
                self.mapping(Some(item), &item_label)?;
                Reply::Message(item.clone())
            });
        }
        let chunks: Option<Vec<usize>> = match value.get("chunks") {
            None => Some(Vec::new()),
            Some(chunks) => chunks.items().and_then(|sizes| {
                sizes
                    .iter()
                    .map(|size| {
                        size.as_int()
                            .filter(|size| *size > 0)
                            .and_then(|size| usize::try_from(size).ok())
                    })
                    .collect()
            }),
        };
        let chunks = chunks.ok_or_else(|| {
            CaseError::invalid(
                &self.at,
                format!("{label}.chunks must be a list of positive byte counts"),
            )
        })?;
        let hang = match value.get("hang") {
            None => Some(false),
            Some(Value::Bool(hang)) => Some(*hang),
            Some(_) => None,
        };
        let hang = hang.ok_or_else(|| {
            CaseError::invalid(&self.at, format!("{label}.hang must be true or false"))
        })?;
        Ok(Step {
            receive: receive.cloned(),
            send: replies,
            chunks,
            hang,
        })
    }

    fn fixture(&self, path: &str, value: &Value) -> Result<Fixture, CaseError> {
        let label = format!("files[{}]", Text::from(path).repr());
        let parts: Vec<&str> = path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        self.require(
            !path.is_empty() && !path.starts_with('/') && !parts.contains(&".."),
            format!("{label} must name a path inside the fixture directory"),
        )?;
        if let Value::Str(text) = value {
            return Ok(Fixture::Text(text.clone()));
        }
        let fields = self.mapping(Some(value), &label)?;
        self.known(fields, &FILE_KEYS, &label)?;
        self.require(
            fields.len() == 1,
            format!("{label} takes one of ['bytes', 'kind', 'size', 'symlink', 'text']"),
        )?;
        if let Some(text) = value.get("text") {
            let text = text.as_text().ok_or_else(|| {
                CaseError::invalid(&self.at, format!("{label}.text must be a string"))
            })?;
            return Ok(Fixture::Text(text.clone()));
        }
        if let Some(data) = value.get("bytes") {
            let data = data.as_text().ok_or_else(|| {
                CaseError::invalid(&self.at, format!("{label}.bytes must be a string"))
            })?;
            return Ok(Fixture::Data(self.raw(data, &format!("{label}.bytes"))?));
        }
        if let Some(size) = value.get("size") {
            let size = size
                .as_int()
                .filter(|size| *size >= 0)
                .and_then(|size| u64::try_from(size).ok())
                .ok_or_else(|| {
                    CaseError::invalid(&self.at, format!("{label}.size must be a byte count"))
                })?;
            return Ok(Fixture::Size(size));
        }
        if let Some(kind) = value.get("kind") {
            return match kind.as_str() {
                Some("directory") => Ok(Fixture::Directory),
                Some("fifo") => Ok(Fixture::Fifo),
                _ => Err(CaseError::invalid(
                    &self.at,
                    format!("{label}.kind must be one of ('directory', 'fifo')"),
                )),
            };
        }
        let target = value
            .get("symlink")
            .and_then(Value::as_text)
            .ok_or_else(|| {
                CaseError::invalid(&self.at, format!("{label}.symlink must be a string"))
            })?;
        Ok(Fixture::Symlink(target.clone()))
    }
}

fn signalled(text: &str) -> bool {
    text.strip_prefix("signal ").is_some_and(|number| {
        let bytes = number.as_bytes();
        matches!(bytes, [b'1'..=b'9'] | [b'1'..=b'9', b'0'..=b'9'])
    })
}

pub fn exit_status(value: Option<&Value>) -> Option<Status> {
    match value? {
        Value::Int(_) => value?
            .as_int()
            .filter(|code| (0..=255).contains(code))
            .map(Status::Code),
        Value::Str(text) => text
            .as_str()
            .filter(|text| *text == TIMED_OUT || signalled(text))
            .map(|text| Status::Text(text.to_owned())),
        Value::Null | Value::Bool(_) | Value::Float(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

pub fn signal_status(value: Option<&Value>) -> Option<Status> {
    match value? {
        Value::Int(_) => value?
            .as_int()
            .filter(|code| (0..=255).contains(code))
            .map(Status::Code),
        Value::Str(text) => text
            .as_str()
            .filter(|text| signalled(text))
            .map(|text| Status::Text(text.to_owned())),
        Value::Null | Value::Bool(_) | Value::Float(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

fn timeout_seconds(value: Option<&Value>, max: f64, default: f64) -> Option<f64> {
    let seconds = match value {
        None => default,
        Some(Value::Int(_)) => value?
            .as_int()
            .map_or(f64::INFINITY, |seconds| seconds as f64),
        Some(Value::Float(seconds)) => *seconds,
        Some(_) => return None,
    };
    (seconds > 0.0 && seconds <= max).then_some(seconds)
}

pub fn checked_timeout(value: Option<&Value>, max: f64, default: f64) -> Option<f64> {
    timeout_seconds(value, max, default)
}

pub fn load(repository: &Repository, name: &str) -> Result<Case, CaseError> {
    let directory = repository.cli_cases().join(name);
    let where_ = directory.join(CASE_FILE);
    let reader = Reader {
        at: repository.relative(&where_),
    };
    let data = read_case(repository, &where_)?;
    let fields = reader.mapping(Some(&data), "a case")?;
    reader.known(fields, &CASE_KEYS, "the case")?;
    let mut stray: Vec<String> = std::fs::read_dir(&directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|file| !CASE_FILES.contains(&file.as_str()))
        .collect();
    stray.sort();
    reader.require(
        stray.is_empty(),
        format!(
            "its directory holds files no case reads: {}",
            py_list(&stray)
        ),
    )?;
    let args = data.get("args").and_then(Value::items).and_then(|items| {
        items
            .iter()
            .map(|item| item.as_text().cloned())
            .collect::<Option<Vec<Text>>>()
    });
    let args =
        args.ok_or_else(|| CaseError::invalid(&reader.at, "args must be a list of strings"))?;
    let program = match data.get("name") {
        None | Some(Value::Null) => None,
        Some(program) => Some(
            program
                .as_str()
                .filter(|program| !program.is_empty() && !program.contains('/'))
                .map(str::to_owned)
                .ok_or_else(|| CaseError::invalid(&reader.at, "name must be a file name"))?,
        ),
    };
    let alone = match data.get("alone") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            return Err(CaseError::invalid(
                &reader.at,
                "alone must be true or false",
            ));
        }
    };
    let empty = Value::Object(Vec::new());
    let env_fields = reader.mapping(Some(data.get("env").unwrap_or(&empty)), "env")?;
    let env: Option<Vec<(String, Option<Text>)>> = env_fields
        .iter()
        .map(|(key, value)| match value {
            Value::Null => Some((key.clone(), None)),
            Value::Str(text) => Some((key.clone(), Some(text.clone()))),
            Value::Bool(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        })
        .collect();
    let env =
        env.ok_or_else(|| CaseError::invalid(&reader.at, "env must map names to strings or null"))?;
    let stdin = match data.get("stdin") {
        None => Some(Text::default()),
        Some(stdin) => stdin.as_text().cloned(),
    };
    let stdin = stdin.ok_or_else(|| CaseError::invalid(&reader.at, "stdin must be a string"))?;
    let stream_fields = reader.mapping(Some(data.get("streams").unwrap_or(&empty)), "streams")?;
    let mut stdout = StreamMode::Pipe;
    let mut stderr = StreamMode::Pipe;
    let mut valid_streams = true;
    for (stream, mode) in stream_fields {
        let mode = mode.as_str().and_then(StreamMode::named);
        match (stream.as_str(), mode) {
            ("stdout", Some(mode)) => stdout = mode,
            ("stderr", Some(mode)) => stderr = mode,
            _ => valid_streams = false,
        }
    }
    reader.require(
        valid_streams,
        "streams must map stdout or stderr to one of ('pipe', 'devnull', 'closed', 'broken')",
    )?;
    for (stream, _) in stream_fields {
        let mode = if stream == "stdout" { stdout } else { stderr };
        let captured = std::fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(stream.as_str())
            });
        reader.require(
            mode == StreamMode::Pipe || !captured,
            format!(
                "a {} {stream} captures nothing, so the case has no {stream} file",
                mode.name()
            ),
        )?;
    }
    let file_fields = reader.mapping(Some(data.get("files").unwrap_or(&empty)), "files")?;
    let socket = match data.get("socket").map(Value::as_str) {
        None | Some(Some("listening")) => Some(SocketMode::Listening),
        Some(Some("late")) => Some(SocketMode::Late),
        Some(Some("absent")) => Some(SocketMode::Absent),
        Some(Some("refusing")) => Some(SocketMode::Refusing),
        Some(_) => None,
    };
    let socket = socket.ok_or_else(|| {
        CaseError::invalid(
            &reader.at,
            "socket must be one of ('listening', 'late', 'absent', 'refusing')",
        )
    })?;
    let no_connections = Vec::new();
    let connections = match data.get("connections") {
        None => Some(&no_connections),
        Some(connections) => connections
            .items()
            .filter(|connections| connections.iter().all(|steps| steps.items().is_some())),
    };
    let connections = connections.ok_or_else(|| {
        CaseError::invalid(&reader.at, "connections must be a list of step lists")
    })?;
    let socket_name = data
        .get("socket")
        .and_then(Value::as_str)
        .unwrap_or("listening");
    reader.require(
        socket.answers() || connections.is_empty(),
        format!("a {socket_name} socket takes no connections"),
    )?;
    let timeout = checked_timeout(
        data.get("timeout"),
        MAX_TIMEOUT_SECONDS,
        DEFAULT_TIMEOUT_SECONDS,
    )
    .ok_or_else(|| {
        CaseError::invalid(&reader.at, "timeout must be seconds above 0 and at most 60")
    })?;
    let terminal = match data.get("terminal") {
        None | Some(Value::Bool(false)) => Some(Terminal::default()),
        Some(Value::Bool(true)) => Some(Terminal {
            stdin: true,
            stdout: true,
        }),
        Some(named) => match named.as_str() {
            Some("stdin") => Some(Terminal {
                stdin: true,
                stdout: false,
            }),
            Some("stdout") => Some(Terminal {
                stdin: false,
                stdout: true,
            }),
            _ => None,
        },
    };
    let terminal = terminal.ok_or_else(|| {
        CaseError::invalid(
            &reader.at,
            "terminal must be true, false, \"stdin\" or \"stdout\"",
        )
    })?;
    reader.require(
        !terminal.stdin || stdin.is_empty(),
        "a case with stdin on the terminal has no stdin",
    )?;
    reader.require(
        !terminal.stdout || stdout == StreamMode::Pipe,
        "a case with stdout on the terminal has a piped stdout",
    )?;
    let signal = match data.get("signal") {
        None | Some(Value::Null) => None,
        Some(signal) => Some(
            signal
                .as_int()
                .filter(|signal| (1..32).contains(signal))
                .and_then(|signal| i32::try_from(signal).ok())
                .ok_or_else(|| CaseError::invalid(&reader.at, "signal must be a signal number"))?,
        ),
    };
    let hangs = connections
        .iter()
        .filter_map(Value::items)
        .flatten()
        .any(|step| matches!(step.get("hang"), Some(Value::Bool(true))));
    reader.require(
        signal.is_none() || hangs,
        "a signal is sent when the broker reaches a step that sets hang, so the case needs one",
    )?;
    let exit = exit_status(data.get("exit")).ok_or_else(|| {
        CaseError::invalid(
            &reader.at,
            "exit must be 0 to 255, 'timed out' or 'signal N'",
        )
    })?;
    let runs_from = reader.day(data.get("from"), "from")?;
    reader.require(
        runs_from.is_none()
            || env.iter().any(|(key, value)| {
                key == "TZ" && value.as_ref().and_then(Text::as_str) == Some(DATED_ZONE)
            }),
        format!(
            "a case with from sets env TZ to {DATED_ZONE}, the zone the runner reads the day in"
        ),
    )?;
    let issue = match data.get("issue") {
        None | Some(Value::Null) => None,
        Some(issue) => Some(issue.as_int().filter(|issue| *issue > 0).ok_or_else(|| {
            CaseError::invalid(
                &reader.at,
                "issue must be the number of the issue that reports the bug the case pins",
            )
        })?),
    };
    let stdin = stdin.surrogateescape().ok_or_else(|| {
        CaseError::invalid(
            &reader.at,
            "stdin holds a surrogate that is not an escaped byte",
        )
    })?;
    let mut files = Vec::new();
    for (path, value) in file_fields {
        files.push((path.clone(), reader.fixture(path, value)?));
    }
    let mut steps = Vec::new();
    for (index, connection) in connections.iter().enumerate() {
        let mut read = Vec::new();
        for (number, step) in connection.items().into_iter().flatten().enumerate() {
            read.push(reader.step(step, &format!("connections[{index}][{number}]"))?);
        }
        steps.push(read);
    }
    Ok(Case {
        name: name.to_owned(),
        directory,
        args,
        program,
        alone,
        env,
        stdin,
        stdout,
        stderr,
        files,
        socket,
        connections: steps,
        timeout,
        exit,
        runs_from,
        issue,
        terminal,
        signal,
    })
}
