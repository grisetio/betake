use std::path::PathBuf;

use super::journal::Query;
use crate::cli::cases::{checked_timeout, read_case, signal_status};
use crate::json::{Text, Value};
use crate::process::{Status, signal_by_name};
use crate::{CaseError, Repository, py_list};

pub const CASE_FILE: &str = "case.json";
pub const PLACES: [&str; 4] = ["data", "runtime", "run", "home"];
pub const DEFAULT_TIMEOUT_SECONDS: f64 = 15.0;
const MAX_TIMEOUT_SECONDS: f64 = 120.0;
const CASE_KEYS: [&str; 4] = ["launch", "place", "steps", "timeout"];
const LAUNCH_KEYS: [&str; 5] = ["clock", "adapter", "arguments", "environment", "vault"];
const PLACE_KEYS: [&str; 3] = ["text", "kind", "mode"];
const ACTIONS: [&str; 11] = [
    "send", "receive", "closed", "hang_up", "journal", "files", "adapter", "vault", "signal",
    "exit", "output",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    File,
    Directory,
    DeadSocket,
    LiveSocket,
}

#[derive(Debug, Clone)]
pub struct Placed {
    pub kind: PlaceKind,
    pub text: String,
    pub mode: u32,
}

#[derive(Debug, Clone)]
pub enum Step {
    Send {
        connection: String,
        frame: Value,
        line: bool,
        socket: Option<String>,
    },
    Receive {
        connection: String,
        frame: Option<Value>,
        line: bool,
    },
    Closed {
        connection: String,
    },
    HangUp {
        connection: String,
    },
    Journal {
        query: Query,
        rows: Option<Vec<Value>>,
    },
    Files {
        tree: Option<Vec<(String, String)>>,
    },
    Adapter {
        launches: Option<Value>,
    },
    Vault {
        asked: Option<Value>,
    },
    Signal {
        name: String,
    },
    Exit {
        status: Option<Status>,
    },
    Output {
        text: Option<String>,
    },
}

impl Step {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Send { .. } => "send",
            Self::Receive { .. } => "receive",
            Self::Closed { .. } => "closed",
            Self::HangUp { .. } => "hangup",
            Self::Journal { .. } => "journal",
            Self::Files { .. } => "files",
            Self::Adapter { .. } => "adapter",
            Self::Vault { .. } => "vault",
            Self::Signal { .. } => "signal",
            Self::Exit { .. } => "exit",
            Self::Output { .. } => "output",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub directory: PathBuf,
    pub clock: bool,
    pub adapter: Vec<Value>,
    pub vault: Option<Value>,
    pub place: Vec<(String, Placed)>,
    pub steps: Vec<Step>,
    pub timeout: f64,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, Option<String>)>,
}

impl Case {
    pub fn stand_in(name: &str, steps: Vec<Step>) -> Self {
        Self {
            name: name.to_owned(),
            directory: PathBuf::new(),
            clock: false,
            adapter: Vec::new(),
            vault: None,
            place: Vec::new(),
            steps,
            timeout: DEFAULT_TIMEOUT_SECONDS,
            arguments: Vec::new(),
            environment: Vec::new(),
        }
    }
}

struct Reader {
    at: String,
}

fn connection_name(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

fn variable_name(text: &str) -> bool {
    text.strip_prefix("BETAKE_").is_some_and(|rest| {
        !rest.is_empty()
            && rest.chars().all(|character| {
                character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
            })
    })
}

fn socket_place(path: &str) -> bool {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    !path.starts_with('/')
        && !parts.contains(&"..")
        && parts.len() > 1
        && parts.first().is_some_and(|top| PLACES.contains(top))
}

fn mode_bits(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 4
        && bytes.first() == Some(&b'0')
        && bytes.iter().all(|byte| (b'0'..=b'7').contains(byte));
    if shaped {
        u32::from_str_radix(text, 8).ok()
    } else {
        None
    }
}

impl Reader {
    fn fail(&self, problem: impl Into<String>) -> CaseError {
        CaseError::invalid(&self.at, problem.into())
    }

    fn require(&self, condition: bool, problem: impl Into<String>) -> Result<(), CaseError> {
        if condition {
            Ok(())
        } else {
            Err(self.fail(problem))
        }
    }

    fn mapping<'v>(
        &self,
        value: Option<&'v Value>,
        label: &str,
    ) -> Result<&'v [(String, Value)], CaseError> {
        value
            .and_then(Value::entries)
            .map(Vec::as_slice)
            .ok_or_else(|| self.fail(format!("{label} must be an object")))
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

    fn placed(&self, path: &str, value: &Value) -> Result<Placed, CaseError> {
        let label = format!("place[{}]", Text::from(path).repr());
        let parts: Vec<&str> = path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        self.require(
            !path.starts_with('/')
                && !parts.contains(&"..")
                && parts.len() > 1
                && parts.first().is_some_and(|top| PLACES.contains(top)),
            format!("{label} must name a path inside one of ['data', 'runtime', 'run', 'home']"),
        )?;
        if let Value::Str(text) = value {
            return Ok(Placed {
                kind: PlaceKind::File,
                text: text.lossy(),
                mode: 0o600,
            });
        }
        let fields = self.mapping(Some(value), &label)?;
        self.known(fields, &PLACE_KEYS, &label)?;
        let kind = match value.get("kind").map(Value::as_str) {
            None | Some(Some("file")) => Some(PlaceKind::File),
            Some(Some("directory")) => Some(PlaceKind::Directory),
            Some(Some("dead-socket")) => Some(PlaceKind::DeadSocket),
            Some(Some("live-socket")) => Some(PlaceKind::LiveSocket),
            Some(_) => None,
        };
        let kind = kind.ok_or_else(|| {
            self.fail(format!(
                "{label}.kind must be one of ('file', 'directory', 'dead-socket', 'live-socket')"
            ))
        })?;
        let text = match value.get("text") {
            None => Some(String::new()),
            Some(text) => text.as_text().map(Text::lossy),
        };
        let text = text
            .filter(|text| kind == PlaceKind::File || text.is_empty())
            .ok_or_else(|| {
                self.fail(format!(
                    "{label}.text must be a string, and only a file has text"
                ))
            })?;
        let default_mode = if kind == PlaceKind::Directory {
            "0700"
        } else {
            "0600"
        };
        let mode = match value.get("mode") {
            None => mode_bits(default_mode),
            Some(mode) => mode.as_str().and_then(mode_bits),
        };
        let mode = mode.ok_or_else(|| {
            self.fail(format!(
                "{label}.mode must be four octal digits such as '0600'"
            ))
        })?;
        Ok(Placed { kind, text, mode })
    }

    fn connection(&self, value: Option<&Value>, label: &str) -> Result<String, CaseError> {
        value
            .and_then(Value::as_str)
            .filter(|name| connection_name(name))
            .map(str::to_owned)
            .ok_or_else(|| self.fail(format!("{label} must name a connection such as 'a'")))
    }

    fn step(&self, value: &Value, label: &str) -> Result<Step, CaseError> {
        let fields = self.mapping(Some(value), label)?;
        let actions: Vec<&str> = fields
            .iter()
            .map(|(key, _)| key.as_str())
            .filter(|key| ACTIONS.contains(key))
            .collect();
        let [action] = actions.as_slice() else {
            return Err(self.fail(format!(
                "{label} takes exactly one of ['adapter', 'closed', 'exit', 'files', 'hang_up', 'journal', 'output', 'receive', 'send', 'signal']"
            )));
        };
        let action = *action;
        let extra: &[&str] = match action {
            "send" => &["frame", "line", "socket"],
            "receive" => &["frame", "line"],
            "journal" => &["rows"],
            _ => &[],
        };
        let mut allowed = extra.to_vec();
        allowed.push(action);
        self.known(fields, &allowed, label)?;
        let subject = value.get(action);
        let null = |value: Option<&Value>| matches!(value, None | Some(Value::Null));
        Ok(match action {
            "send" => {
                let connection = self.connection(subject, &format!("{label}.send"))?;
                let line = value.get("line").is_some();
                self.require(
                    line != value.get("frame").is_some(),
                    format!("{label} takes exactly one of ['frame', 'line']"),
                )?;
                let key = if line { "line" } else { "frame" };
                let socket = match value.get("socket") {
                    None => None,
                    Some(socket) => Some(
                        socket
                            .as_str()
                            .filter(|socket| socket_place(socket))
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                self.fail(format!(
                                    "{label}.socket must name a path inside one of ['data', 'runtime', 'run', 'home']"
                                ))
                            })?,
                    ),
                };
                Step::Send {
                    connection,
                    frame: Value::Object(
                        self.mapping(value.get(key), &format!("{label}.{key}"))?
                            .to_vec(),
                    ),
                    line,
                    socket,
                }
            }
            "receive" => {
                let connection = self.connection(subject, &format!("{label}.receive"))?;
                let frame = value
                    .get("frame")
                    .or_else(|| value.get("line"))
                    .filter(|frame| !matches!(frame, Value::Null));
                let frame = match frame {
                    None => None,
                    Some(frame) => Some(Value::Object(
                        self.mapping(Some(frame), &format!("{label}.frame"))?
                            .to_vec(),
                    )),
                };
                Step::Receive {
                    connection,
                    frame,
                    line: false,
                }
            }
            "closed" => Step::Closed {
                connection: self.connection(subject, &format!("{label}.closed"))?,
            },
            "hang_up" => Step::HangUp {
                connection: self.connection(subject, &format!("{label}.hang_up"))?,
            },
            "journal" => {
                let query = subject
                    .and_then(Value::as_str)
                    .and_then(Query::named)
                    .ok_or_else(|| {
                        self.fail(format!(
                            "{label}.journal must be one of ['events', 'metadata']"
                        ))
                    })?;
                let rows = value
                    .get("rows")
                    .filter(|rows| !matches!(rows, Value::Null));
                let rows = match rows {
                    None => None,
                    Some(rows) => {
                        let items = rows.items().ok_or_else(|| {
                            self.fail(format!("{label}.rows must be a list of row objects"))
                        })?;
                        let mut read = Vec::new();
                        for (number, row) in items.iter().enumerate() {
                            read.push(Value::Object(
                                self.mapping(Some(row), &format!("{label}.rows[{number}]"))?
                                    .to_vec(),
                            ));
                        }
                        Some(read)
                    }
                };
                Step::Journal { query, rows }
            }
            "files" => {
                if null(subject) {
                    Step::Files { tree: None }
                } else {
                    let tree = self.mapping(subject, &format!("{label}.files"))?;
                    let tree: Option<Vec<(String, String)>> = tree
                        .iter()
                        .map(|(path, entry)| {
                            entry.as_str().map(|entry| (path.clone(), entry.to_owned()))
                        })
                        .collect();
                    let tree = tree.ok_or_else(|| {
                        self.fail(format!(
                            "{label}.files must map paths to 'kind mode' strings"
                        ))
                    })?;
                    Step::Files { tree: Some(tree) }
                }
            }
            "adapter" => {
                if null(subject) {
                    Step::Adapter { launches: None }
                } else {
                    let launches = subject
                        .and_then(Value::items)
                        .filter(|launches| launches.iter().all(|launch| launch.items().is_some()))
                        .ok_or_else(|| {
                            self.fail(format!(
                                "{label}.adapter must be null or one list of messages per launch"
                            ))
                        })?;
                    for (launch, messages) in launches.iter().enumerate() {
                        for (number, message) in messages.items().into_iter().flatten().enumerate()
                        {
                            self.mapping(
                                Some(message),
                                &format!("{label}.adapter[{launch}][{number}]"),
                            )?;
                        }
                    }
                    Step::Adapter {
                        launches: subject.cloned(),
                    }
                }
            }
            "vault" => {
                if null(subject) {
                    Step::Vault { asked: None }
                } else {
                    let asked = subject.and_then(Value::items).ok_or_else(|| {
                        self.fail(format!(
                            "{label}.vault must be null or the list of requests the vault received"
                        ))
                    })?;
                    for (number, request) in asked.iter().enumerate() {
                        self.mapping(Some(request), &format!("{label}.vault[{number}]"))?;
                    }
                    Step::Vault {
                        asked: subject.cloned(),
                    }
                }
            }
            "signal" => Step::Signal {
                name: subject
                    .and_then(Value::as_str)
                    .filter(|name| signal_by_name(name).is_some())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        self.fail(format!("{label}.signal must name a signal such as 'TERM'"))
                    })?,
            },
            "output" => {
                if null(subject) {
                    Step::Output { text: None }
                } else {
                    Step::Output {
                        text: Some(
                            subject
                                .and_then(Value::as_text)
                                .map(Text::lossy)
                                .ok_or_else(|| {
                                    self.fail(format!(
                                        "{label}.output must be null or the text the broker printed"
                                    ))
                                })?,
                        ),
                    }
                }
            }
            _ => {
                if null(subject) {
                    Step::Exit { status: None }
                } else {
                    Step::Exit {
                        status: Some(signal_status(subject).ok_or_else(|| {
                            self.fail(format!("{label}.exit must be null, 0 to 255 or 'signal N'"))
                        })?),
                    }
                }
            }
        })
    }
}

pub fn case_names(repository: &Repository) -> Vec<String> {
    crate::cli::cases::case_names(&repository.broker_cases())
}

pub fn load(repository: &Repository, name: &str) -> Result<Case, CaseError> {
    let directory = repository.broker_cases().join(name);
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
        .filter(|file| file != CASE_FILE)
        .collect();
    stray.sort();
    reader.require(
        stray.is_empty(),
        format!(
            "its directory holds files no case reads: {}",
            py_list(&stray)
        ),
    )?;
    let empty = Value::Object(Vec::new());
    let launch_value = data.get("launch").unwrap_or(&empty);
    let launch = reader.mapping(Some(launch_value), "launch")?;
    reader.known(launch, &LAUNCH_KEYS, "launch")?;
    let clock = match launch_value.get("clock") {
        None => Some(false),
        Some(Value::Bool(clock)) => Some(*clock),
        Some(_) => None,
    };
    let clock = clock.ok_or_else(|| reader.fail("launch.clock must be true or false"))?;
    let no_scripts = Vec::new();
    let scripts = match launch_value.get("adapter") {
        None => Some(&no_scripts),
        Some(scripts) => scripts.items(),
    };
    let scripts =
        scripts.ok_or_else(|| reader.fail("launch.adapter must be a list of adapter scripts"))?;
    let mut adapter = Vec::new();
    for (number, script) in scripts.iter().enumerate() {
        adapter.push(Value::Object(
            reader
                .mapping(Some(script), &format!("launch.adapter[{number}]"))?
                .to_vec(),
        ));
    }
    let vault = match launch_value.get("vault") {
        None => None,
        Some(script) => Some(Value::Object(
            reader.mapping(Some(script), "launch.vault")?.to_vec(),
        )),
    };
    let arguments = match launch_value.get("arguments") {
        None => Some(Vec::new()),
        Some(arguments) => arguments.items().and_then(|items| {
            items
                .iter()
                .map(|item| item.as_text().map(Text::lossy))
                .collect::<Option<Vec<String>>>()
        }),
    };
    let arguments =
        arguments.ok_or_else(|| reader.fail("launch.arguments must be a list of strings"))?;
    let environment = reader.mapping(
        Some(launch_value.get("environment").unwrap_or(&empty)),
        "launch.environment",
    )?;
    let changes: Option<Vec<(String, Option<String>)>> = environment
        .iter()
        .map(|(name, value)| {
            if !variable_name(name) {
                return None;
            }
            match value {
                Value::Null => Some((name.clone(), None)),
                Value::Str(text) => Some((name.clone(), Some(text.lossy()))),
                Value::Bool(_)
                | Value::Int(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_) => None,
            }
        })
        .collect();
    let changes = changes.ok_or_else(|| {
        reader
            .fail("launch.environment must map BETAKE_ variables to a string, or null to unset one")
    })?;
    let place = reader.mapping(Some(data.get("place").unwrap_or(&empty)), "place")?;
    let steps = data
        .get("steps")
        .and_then(Value::items)
        .filter(|steps| !steps.is_empty())
        .ok_or_else(|| reader.fail("steps must be a non-empty list"))?;
    let timeout = checked_timeout(
        data.get("timeout"),
        MAX_TIMEOUT_SECONDS,
        DEFAULT_TIMEOUT_SECONDS,
    )
    .ok_or_else(|| reader.fail("timeout must be seconds above 0 and at most 120"))?;
    let mut read = Vec::new();
    let mut lines = std::collections::BTreeMap::new();
    for (number, step) in steps.iter().enumerate() {
        let mut step = reader.step(step, &format!("steps[{number}]"))?;
        match &mut step {
            Step::Send {
                connection, line, ..
            } => {
                let opened = *lines.entry(connection.clone()).or_insert(*line);
                reader.require(
                    opened == *line,
                    format!("steps[{number}] mixes frames and lines on {connection}"),
                )?;
            }
            Step::Receive {
                connection, line, ..
            } => *line = lines.get(connection.as_str()).copied().unwrap_or(false),
            Step::Closed { .. }
            | Step::HangUp { .. }
            | Step::Journal { .. }
            | Step::Files { .. }
            | Step::Adapter { .. }
            | Step::Vault { .. }
            | Step::Signal { .. }
            | Step::Exit { .. }
            | Step::Output { .. } => {}
        }
        read.push(step);
    }
    let mut exited = false;
    for (number, step) in read.iter().enumerate() {
        exited = exited || matches!(step, Step::Exit { .. });
        if matches!(step, Step::Vault { .. }) {
            reader.require(
                vault.is_some(),
                format!("steps[{number}].vault needs launch.vault"),
            )?;
        }
        if matches!(step, Step::Adapter { .. }) {
            reader.require(
                !adapter.is_empty() && exited,
                format!(
                    "steps[{number}].adapter needs launch.adapter and an earlier exit step, since the adapter has read everything only once the broker has stopped"
                ),
            )?;
        }
    }
    let mut placed = Vec::new();
    for (path, value) in place {
        placed.push((path.clone(), reader.placed(path, value)?));
    }
    Ok(Case {
        name: name.to_owned(),
        directory,
        clock,
        adapter,
        vault,
        place: placed,
        steps: read,
        timeout,
        arguments,
        environment: changes,
    })
}
