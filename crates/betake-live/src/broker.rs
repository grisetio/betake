use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Map, Value, json};

use crate::clock;
use crate::engine::{BROKER_BIN_ENV, Environ, process_environ};
use crate::run::{exit_code, wait_until};

pub const CLI_ENV: &str = "BETAKE_BIN";
pub const START_BROWSER_ENV: &str = "BETAKE_START_BROWSER";
const AGENT_THREAD_VARIABLES: [&str; 2] = ["T3CODE_THREAD_ID", "T3_THREAD_ID"];
pub const CONTROLLABLE_CLOCK_FLAG: &str = "--controllable-clock";
pub const HANG_GUARD: Duration = Duration::from_secs(120);
pub const BROWSER_TIMEOUT: Duration = Duration::from_secs(120);
pub const BROKER_READY: Duration = Duration::from_secs(30);
pub const BROKER_STOP: Duration = Duration::from_secs(60);
pub const BROKER_LOG_TAIL_BYTES: usize = 4000;
pub const END_SESSION_OPERATION: &str = "harness.end_session";
pub const CHECK_BROWSER_OPERATION: &str = "harness.check_browser";
pub const JOURNAL_BUSY: Duration = Duration::from_secs(5);
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BrokerError {
    #[error("{0}")]
    Unset(String),
    #[error("the broker socket failed: {0}")]
    Socket(#[from] io::Error),
    #[error("connection closed before the frame {0}")]
    Closed(&'static str),
    #[error("the broker sent a frame of {0} bytes, past the limit")]
    FrameTooLarge(usize),
    #[error("the broker sent a frame that is not a JSON object: {0}")]
    Payload(String),
    #[error("broker rejected command connection: {0}")]
    Rejected(String),
    #[error("broker refused the harness role: {0}")]
    HarnessRefused(String),
    #[error("broker refused the clock role: {0}")]
    ClockRefused(String),
    #[error("{0}")]
    Exit(String),
    #[error("the journal cannot be read: {0}")]
    Journal(#[from] rusqlite::Error),
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
}

impl BrokerError {
    pub fn is_assertion(&self) -> bool {
        match self {
            Self::Exit(_) => true,
            Self::Unset(_)
            | Self::Socket(_)
            | Self::Closed(_)
            | Self::FrameTooLarge(_)
            | Self::Payload(_)
            | Self::Rejected(_)
            | Self::HarnessRefused(_)
            | Self::ClockRefused(_)
            | Self::Journal(_)
            | Self::File { .. } => false,
        }
    }

    fn file(path: &Path, source: io::Error) -> Self {
        Self::File {
            path: path.to_path_buf(),
            source,
        }
    }
}

pub fn encode_frame(message: &Value) -> Result<Vec<u8>, BrokerError> {
    let payload =
        serde_json::to_vec(message).map_err(|error| BrokerError::Payload(error.to_string()))?;
    let length = u32::try_from(payload.len())
        .ok()
        .filter(|_| payload.len() <= MAX_FRAME_BYTES)
        .ok_or(BrokerError::FrameTooLarge(payload.len()))?;
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend_from_slice(&payload);
    Ok(frame)
}

fn closed_or(error: io::Error, part: &'static str) -> BrokerError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        BrokerError::Closed(part)
    } else {
        BrokerError::Socket(error)
    }
}

pub fn receive_message(connection: &mut UnixStream) -> Result<Value, BrokerError> {
    let mut prefix = [0_u8; 4];
    connection
        .read_exact(&mut prefix)
        .map_err(|error| closed_or(error, "prefix"))?;
    let length = usize::try_from(u32::from_be_bytes(prefix)).unwrap_or(usize::MAX);
    if length > MAX_FRAME_BYTES {
        return Err(BrokerError::FrameTooLarge(length));
    }
    let mut payload = vec![0_u8; length];
    connection
        .read_exact(&mut payload)
        .map_err(|error| closed_or(error, "payload"))?;
    let message: Value = serde_json::from_slice(&payload)
        .map_err(|error| BrokerError::Payload(error.to_string()))?;
    if !message.is_object() {
        return Err(BrokerError::Payload(message.to_string()));
    }
    Ok(message)
}

pub fn result_of(message: &Value) -> Value {
    message.get("result").cloned().unwrap_or(Value::Null)
}

pub fn error_of(message: &Value) -> Value {
    message.get("error").cloned().unwrap_or(Value::Null)
}

fn hello(role: &str, session: Option<&str>) -> Value {
    let mut hello = json!({
        "type": "hello",
        "protocol": {"major": 1, "minors": [0]},
        "role": role,
    });
    if let (Some(session), Some(object)) = (session, hello.as_object_mut()) {
        object.insert("session".into(), Value::from(session));
    }
    hello
}

fn connect(socket_path: &Path, timeout: Duration) -> Result<UnixStream, BrokerError> {
    let connection = UnixStream::connect(socket_path)?;
    connection.set_read_timeout(Some(timeout))?;
    connection.set_write_timeout(Some(timeout))?;
    Ok(connection)
}

pub fn connect_command(
    socket_path: &Path,
    session: Option<&str>,
    timeout: Duration,
) -> Result<UnixStream, BrokerError> {
    let mut connection = connect(socket_path, timeout)?;
    connection.write_all(&encode_frame(&hello("command", session))?)?;
    let welcome = receive_message(&mut connection)?;
    if welcome.get("type").and_then(Value::as_str) != Some("welcome") {
        return Err(BrokerError::Rejected(welcome.to_string()));
    }
    Ok(connection)
}

fn tell_role(
    socket_path: &Path,
    role: &str,
    session: Option<&str>,
    request: (&str, &str, Map<String, Value>),
    timeout: Duration,
    refused: fn(String) -> BrokerError,
) -> Result<Value, BrokerError> {
    let (request_id, operation, arguments) = request;
    let mut connection = connect(socket_path, timeout)?;
    connection.write_all(&encode_frame(&hello(role, session))?)?;
    let welcome = receive_message(&mut connection)?;
    if welcome.get("type").and_then(Value::as_str) != Some("welcome") {
        return Err(refused(welcome.to_string()));
    }
    connection.write_all(&encode_frame(&json!({
        "type": "request",
        "request_id": request_id,
        "operation": operation,
        "arguments": Value::Object(arguments),
    }))?)?;
    let answer = receive_message(&mut connection)?;
    if answer.get("status").and_then(Value::as_str) != Some("succeeded") {
        return Err(refused(answer.to_string()));
    }
    Ok(result_of(&answer))
}

pub fn tell_harness(
    socket_path: &Path,
    operation: &str,
    session: Option<&str>,
    arguments: Map<String, Value>,
    timeout: Duration,
) -> Result<Value, BrokerError> {
    tell_role(
        socket_path,
        "harness",
        session,
        ("harness", operation, arguments),
        timeout,
        BrokerError::HarnessRefused,
    )
}

pub fn tell_clock(
    socket_path: &Path,
    operation: &str,
    arguments: Map<String, Value>,
    timeout: Duration,
) -> Result<Value, BrokerError> {
    tell_role(
        socket_path,
        "clock",
        None,
        ("clock", operation, arguments),
        timeout,
        BrokerError::ClockRefused,
    )
}

pub fn send_command_request(
    connection: &mut UnixStream,
    request_id: &str,
    operation: &str,
    arguments: Value,
    debug: bool,
) -> Result<(), BrokerError> {
    let mut message = json!({
        "type": "request",
        "request_id": request_id,
        "operation": operation,
        "arguments": arguments,
    });
    if let (true, Some(object)) = (debug, message.as_object_mut()) {
        object.insert("debug".into(), Value::Bool(true));
    }
    connection.write_all(&encode_frame(&message)?)?;
    Ok(())
}

pub fn open_command_request(
    socket_path: &Path,
    session: Option<&str>,
    request_id: &str,
    operation: &str,
    arguments: Value,
    timeout: Duration,
    debug: bool,
) -> Result<UnixStream, BrokerError> {
    let mut connection = connect_command(socket_path, session, timeout)?;
    send_command_request(&mut connection, request_id, operation, arguments, debug)?;
    Ok(connection)
}

fn named_program(
    environ: &Environ,
    variable: &str,
    missing: String,
) -> Result<PathBuf, BrokerError> {
    let Some(named) = environ.get(variable).filter(|named| !named.is_empty()) else {
        return Err(BrokerError::Unset(missing));
    };
    Ok(std::path::absolute(named).unwrap_or_else(|_| PathBuf::from(named)))
}

pub fn project_cli(environ: &Environ) -> Result<PathBuf, BrokerError> {
    let executable = named_program(
        environ,
        CLI_ENV,
        format!(
            "{CLI_ENV} is unset; build betake with devenv shell -- cargo build --locked --bin betake and set {CLI_ENV} to target/debug/betake"
        ),
    )?;
    if !executable.is_file() {
        return Err(BrokerError::Unset(format!(
            "{CLI_ENV} names no file: {}",
            executable.display()
        )));
    }
    Ok(executable)
}

pub fn broker_bin(environ: &Environ) -> Result<PathBuf, BrokerError> {
    let Some(value) = environ
        .get(BROKER_BIN_ENV)
        .filter(|value| !value.is_empty())
    else {
        return Err(BrokerError::Unset(format!(
            "{BROKER_BIN_ENV} is unset; build betake-broker with devenv shell -- cargo build --locked --bin betake-broker and set {BROKER_BIN_ENV} to target/debug/betake-broker"
        )));
    };
    if value.contains('/') {
        return Ok(std::path::absolute(value).unwrap_or_else(|_| PathBuf::from(value)));
    }
    Ok(PathBuf::from(value))
}

pub fn isolated_environment(environ: &Environ) -> Environ {
    environ
        .iter()
        .filter(|(name, _)| {
            !name.starts_with("BETAKE_") && !AGENT_THREAD_VARIABLES.contains(&name.as_str())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

pub fn client_environment(socket_path: &Path, session: Option<&str>) -> Environ {
    let mut environment = isolated_environment(&process_environ());
    environment.insert(
        "BETAKE_SOCKET_PATH".into(),
        socket_path.display().to_string(),
    );
    if let Some(session) = session {
        environment.insert("BETAKE_SESSION".into(), session.into());
    }
    environment
}

pub fn private_directory(path: &Path) -> Result<(), BrokerError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| BrokerError::file(path, error))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| BrokerError::file(path, error))
}

pub fn write_private_file(path: &Path, payload: &[u8]) -> Result<PathBuf, BrokerError> {
    if let Some(parent) = path.parent() {
        private_directory(parent)?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staged = path.with_file_name(format!(".{name}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&staged)
        .map_err(|error| BrokerError::file(&staged, error))?;
    file.write_all(payload)
        .map_err(|error| BrokerError::file(&staged, error))?;
    drop(file);
    std::fs::rename(&staged, path).map_err(|error| BrokerError::file(path, error))?;
    Ok(path.to_path_buf())
}

pub fn write_private_json(
    path: &Path,
    record: &impl serde::Serialize,
) -> Result<PathBuf, BrokerError> {
    let payload =
        serde_json::to_vec(record).map_err(|error| BrokerError::Payload(error.to_string()))?;
    write_private_file(path, &payload)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEvent {
    pub sequence: i64,
    pub state: String,
    pub generation: i64,
    pub cause: Option<String>,
}

pub fn browser_events(journal_path: &Path, after: i64) -> Result<Vec<BrowserEvent>, BrokerError> {
    if !journal_path.is_file() {
        return Ok(Vec::new());
    }
    let journal = Connection::open_with_flags(
        journal_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    journal.busy_timeout(JOURNAL_BUSY)?;
    let mut statement = journal.prepare(
        "SELECT sequence, state_to, browser_generation, error_code, diagnostic_stage, sanitized_cause FROM journal_events \
         WHERE state_domain = 'browser' AND workspace_id IS NULL \
         AND sequence > ?1 ORDER BY sequence",
    )?;
    let rows = statement.query_map([after], |row| {
        let cause: Vec<String> = [row.get::<_, Option<String>>(3)?, row.get(4)?, row.get(5)?]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        Ok(BrowserEvent {
            sequence: row.get(0)?,
            state: row.get(1)?,
            generation: row.get::<_, Option<i64>>(2)?.unwrap_or_default(),
            cause: (!cause.is_empty()).then(|| cause.join(": ")),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[derive(Debug)]
pub struct BrokerProcess {
    pub socket_path: PathBuf,
    pub log_path: PathBuf,
    pub journal_path: PathBuf,
    pub environ: Environ,
    pub kept: bool,
    pub controllable_clock: bool,
    program: Option<PathBuf>,
    process: Option<Child>,
}

impl BrokerProcess {
    pub fn new(
        socket_path: PathBuf,
        log_path: PathBuf,
        journal_path: PathBuf,
        environ: Environ,
        kept: bool,
    ) -> Self {
        Self {
            socket_path,
            log_path,
            journal_path,
            environ,
            kept,
            controllable_clock: false,
            program: None,
            process: None,
        }
    }

    pub fn running(&self) -> bool {
        self.process.is_some()
    }

    pub fn alive(&mut self) -> bool {
        self.process
            .as_mut()
            .is_some_and(|process| matches!(process.try_wait(), Ok(None)))
    }

    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(Child::id)
    }

    fn program_name(&self) -> String {
        self.program.as_ref().map_or_else(
            || "betake-broker".into(),
            |program| program.display().to_string(),
        )
    }

    pub fn log_tail(&self) -> String {
        let Ok(data) = std::fs::read(&self.log_path) else {
            return String::new();
        };
        let start = data.len().saturating_sub(BROKER_LOG_TAIL_BYTES);
        String::from_utf8_lossy(data.get(start..).unwrap_or_default()).into_owned()
    }

    pub fn start(&mut self) -> Result<(), BrokerError> {
        self.start_from(&process_environ())
    }

    pub fn start_from(&mut self, caller: &Environ) -> Result<(), BrokerError> {
        if self.process.is_some() {
            return Ok(());
        }
        let after = browser_events(&self.journal_path, 0)?
            .last()
            .map_or(0, |event| event.sequence);
        let program = broker_bin(caller)?;
        self.program = Some(program.clone());
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
            .map_err(|error| BrokerError::file(&self.log_path, error))?;
        let stderr = log
            .try_clone()
            .map_err(|error| BrokerError::file(&self.log_path, error))?;
        let mut command = Command::new(&program);
        if self.controllable_clock {
            command.arg(CONTROLLABLE_CLOCK_FLAG);
        }
        let process = command
            .env_clear()
            .envs(&self.environ)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr))
            .spawn()
            .map_err(|error| BrokerError::file(&program, error))?;
        self.process = Some(process);
        let ready = self.await_listening().and_then(|()| {
            if self
                .environ
                .get(START_BROWSER_ENV)
                .is_some_and(|value| value == "1")
            {
                self.await_browser(after)
            } else {
                Ok(())
            }
        });
        if ready.is_err() {
            let _ = self.terminate();
        }
        ready
    }

    fn await_listening(&mut self) -> Result<(), BrokerError> {
        let deadline = clock::now() + BROKER_READY;
        while !self.listening() {
            let exited = self
                .process
                .as_mut()
                .and_then(|process| process.try_wait().ok().flatten());
            if let Some(status) = exited {
                return Err(BrokerError::Exit(format!(
                    "{} exited {} before listening:\n{}",
                    self.program_name(),
                    exit_code(status).unwrap_or_default(),
                    self.log_tail()
                )));
            }
            if clock::now() > deadline {
                return Err(BrokerError::Exit(format!(
                    "{} did not listen in time",
                    self.program_name()
                )));
            }
            clock::pause(Duration::from_millis(50));
        }
        Ok(())
    }

    fn await_browser(&self, after: i64) -> Result<(), BrokerError> {
        let deadline = clock::now() + BROWSER_TIMEOUT;
        loop {
            let events = browser_events(&self.journal_path, after)?;
            let states: Vec<&str> = events.iter().map(|event| event.state.as_str()).collect();
            if states.contains(&"running") {
                return Ok(());
            }
            if states.contains(&"failed") || clock::now() > deadline {
                let causes: Vec<&str> = events
                    .iter()
                    .filter_map(|event| event.cause.as_deref())
                    .collect();
                let because = if causes.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", causes.join("; "))
                };
                return Err(BrokerError::Exit(format!(
                    "the browser did not start: {states:?}{because}\n{}",
                    self.log_tail()
                )));
            }
            clock::pause(Duration::from_millis(100));
        }
    }

    fn listening(&self) -> bool {
        UnixStream::connect(&self.socket_path).is_ok()
    }

    fn terminate(&mut self) -> Option<i32> {
        let Some(mut process) = self.process.take() else {
            return Some(0);
        };
        if matches!(process.try_wait(), Ok(None)) {
            let _ = kill_process(Pid::from_child(&process), Signal::TERM);
        }
        match wait_until(&mut process, clock::now() + BROKER_STOP) {
            Ok(Some(status)) => exit_code(status),
            Ok(None) | Err(_) => {
                let _ = process.kill();
                let _ = process.wait();
                None
            }
        }
    }

    pub fn stop(&mut self) -> Result<(), BrokerError> {
        match self.terminate() {
            None => Err(BrokerError::Exit(format!(
                "{} did not stop in time:\n{}",
                self.program_name(),
                self.log_tail()
            ))),
            Some(0) => Ok(()),
            Some(code) => Err(BrokerError::Exit(format!(
                "{} exited {code}:\n{}",
                self.program_name(),
                self.log_tail()
            ))),
        }
    }
}

impl Drop for BrokerProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

pub fn read_log(path: &Path) -> String {
    let mut text = String::new();
    if let Ok(mut file) = File::open(path) {
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_ok() {
            text = String::from_utf8_lossy(&bytes).into_owned();
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    use serde_json::{Map, Value, json};

    use rustix::process::{Pid, test_kill_process};

    use super::{
        BrokerError, BrokerProcess, BrowserEvent, START_BROWSER_ENV, browser_events,
        connect_command, encode_frame, isolated_environment, receive_message, tell_clock,
        tell_harness, write_private_json,
    };
    use crate::engine::{BROKER_BIN_ENV, Environ};
    use crate::tempdir::TempDir;

    fn serve(listener: UnixListener, replies: Vec<Value>) -> std::thread::JoinHandle<Vec<Value>> {
        std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            for reply in replies {
                received.push(receive_message(&mut connection).unwrap());
                connection
                    .write_all(&encode_frame(&reply).unwrap())
                    .unwrap();
            }
            received
        })
    }

    #[test]
    fn the_harness_role_sends_its_operation_session_and_arguments() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let socket = root.path().join("b.sock");
        let server = serve(
            UnixListener::bind(&socket).unwrap(),
            vec![
                json!({"type": "welcome"}),
                json!({"type": "result", "status": "succeeded", "result": {"healthy": true}}),
            ],
        );
        let result = tell_harness(
            &socket,
            "harness.check_browser",
            Some("live-1-agent"),
            Map::new(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(json!({"healthy": true}), result);
        let received = server.join().unwrap();
        assert_eq!(
            json!({"type": "hello", "protocol": {"major": 1, "minors": [0]}, "role": "harness", "session": "live-1-agent"}),
            received[0]
        );
        assert_eq!(
            json!({"type": "request", "request_id": "harness", "operation": "harness.check_browser", "arguments": {}}),
            received[1]
        );
    }

    #[test]
    fn the_clock_role_advances_the_controllable_clock() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let socket = root.path().join("b.sock");
        let server = serve(
            UnixListener::bind(&socket).unwrap(),
            vec![
                json!({"type": "welcome"}),
                json!({"type": "result", "status": "succeeded", "result": {"monotonic_us": 5000}}),
            ],
        );
        let mut arguments = Map::new();
        arguments.insert("us".into(), json!(5000));
        let result =
            tell_clock(&socket, "clock.advance", arguments, Duration::from_secs(10)).unwrap();
        assert_eq!(json!({"monotonic_us": 5000}), result);
        let received = server.join().unwrap();
        assert_eq!(
            json!({"type": "hello", "protocol": {"major": 1, "minors": [0]}, "role": "clock"}),
            received[0]
        );
        assert_eq!(
            json!({"type": "request", "request_id": "clock", "operation": "clock.advance", "arguments": {"us": 5000}}),
            received[1]
        );
    }

    #[test]
    fn a_refused_clock_connection_names_the_answer() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let socket = root.path().join("b.sock");
        let server = serve(
            UnixListener::bind(&socket).unwrap(),
            vec![json!({"type": "refused", "reason": "clock_role_refused"})],
        );
        let error =
            tell_clock(&socket, "clock.read", Map::new(), Duration::from_secs(10)).unwrap_err();
        assert!(matches!(error, BrokerError::ClockRefused(_)), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn browser_events_wait_out_a_writer_holding_the_journal() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let journal = root.path().join("journal.sqlite3");
        let writer = rusqlite::Connection::open(&journal).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE journal_events (sequence INTEGER, state_domain TEXT, workspace_id TEXT, \
                 state_to TEXT, browser_generation INTEGER, error_code TEXT, diagnostic_stage TEXT, \
                 sanitized_cause TEXT); \
                 INSERT INTO journal_events VALUES (1, 'browser', NULL, 'running', 2, NULL, NULL, NULL); \
                 BEGIN EXCLUSIVE;",
            )
            .unwrap();
        let released = std::thread::spawn(move || {
            crate::clock::pause(Duration::from_millis(300));
            writer.execute_batch("COMMIT;").unwrap();
        });
        let events = browser_events(&journal, 0).unwrap();
        released.join().unwrap();
        assert_eq!(
            vec![BrowserEvent {
                sequence: 1,
                state: "running".into(),
                generation: 2,
                cause: None,
            }],
            events
        );
    }

    #[test]
    fn a_refused_command_connection_names_the_answer() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let socket = root.path().join("b.sock");
        let server = serve(
            UnixListener::bind(&socket).unwrap(),
            vec![json!({"type": "refused", "reason": "busy"})],
        );
        let error = connect_command(&socket, None, Duration::from_secs(10)).unwrap_err();
        assert!(matches!(error, BrokerError::Rejected(_)), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn private_files_are_owner_only() {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let path = root.path().join("launch").join("prefs.json");
        write_private_json(&path, &json!({"a": 1})).unwrap();
        assert_eq!(
            0o600,
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777
        );
        assert_eq!(
            0o700,
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        );
        assert_eq!("{\"a\":1}", std::fs::read_to_string(&path).unwrap());
    }

    #[test]
    fn the_isolated_environment_drops_every_session_variable() {
        let environ: Environ = [
            ("BETAKE_SESSION", "s"),
            ("T3CODE_THREAD_ID", "f3dd9ece-5186-45f3-b5ac-bbce00a983cf"),
            ("T3_THREAD_ID", "thread:delegated-task:1"),
            ("PATH", "/bin"),
            ("HOME", "/h"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
        let isolated = isolated_environment(&environ);
        assert_eq!(
            vec!["HOME", "PATH"],
            isolated.keys().map(String::as_str).collect::<Vec<_>>()
        );
    }

    const FAKE_BROKER: &str = "#!/bin/sh\n\
        if [ -n \"${FAKE_JOURNAL_SOURCE-}\" ]; then cp \"$FAKE_JOURNAL_SOURCE\" \"$FAKE_JOURNAL\"; fi\n\
        trap 'kill $! 2>/dev/null; exit 0' TERM\n\
        sleep 600 &\n\
        echo $$ > \"$FAKE_PID.tmp\"\n\
        mv \"$FAKE_PID.tmp\" \"$FAKE_PID\"\n\
        wait\n";

    const PID_WAIT: Duration = Duration::from_secs(20);

    struct FakeBroker {
        root: TempDir,
        binary: std::path::PathBuf,
        pid_path: std::path::PathBuf,
        socket_path: std::path::PathBuf,
    }

    impl FakeBroker {
        fn new() -> Self {
            let root = TempDir::new("betake-live-test-", None).unwrap();
            let binary = root.resolved().join("betake-broker");
            std::fs::write(&binary, FAKE_BROKER).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            let pid_path = root.resolved().join("broker.pid");
            let socket_path = root.resolved().join("broker.sock");
            Self {
                root,
                binary,
                pid_path,
                socket_path,
            }
        }

        fn process(&self, environ: &[(&str, String)]) -> BrokerProcess {
            let mut broker_environ: Environ = [
                ("PATH", std::env::var("PATH").unwrap_or_default()),
                ("FAKE_PID", self.pid_path.display().to_string()),
            ]
            .into_iter()
            .chain(environ.iter().cloned())
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
            broker_environ.insert(
                "BETAKE_SOCKET_PATH".into(),
                self.socket_path.display().to_string(),
            );
            BrokerProcess::new(
                self.socket_path.clone(),
                self.root.resolved().join("broker.log"),
                self.root.resolved().join("journal.sqlite3"),
                broker_environ,
                false,
            )
        }

        fn listen_once_started(&self) -> std::thread::JoinHandle<UnixListener> {
            let pid_path = self.pid_path.clone();
            let socket_path = self.socket_path.clone();
            std::thread::spawn(move || {
                let deadline = crate::clock::now() + PID_WAIT;
                while !pid_path.is_file() {
                    assert!(
                        crate::clock::now() < deadline,
                        "the fake broker wrote no pid to {}",
                        pid_path.display()
                    );
                    crate::clock::pause(Duration::from_millis(10));
                }
                UnixListener::bind(socket_path).unwrap()
            })
        }

        fn pid(&self) -> i32 {
            std::fs::read_to_string(&self.pid_path)
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }
    }

    fn relative_to_current_dir(path: &std::path::Path) -> std::path::PathBuf {
        let current = std::env::current_dir().unwrap();
        let mut relative = std::path::PathBuf::new();
        for _ in current.components().skip(1) {
            relative.push("..");
        }
        relative.join(path.strip_prefix("/").unwrap())
    }

    #[test]
    fn a_relative_broker_path_runs_that_file_not_one_on_the_path() {
        let fake = FakeBroker::new();
        let relative = relative_to_current_dir(&fake.binary);
        assert!(relative.is_relative());
        let caller: Environ = [(BROKER_BIN_ENV.to_owned(), relative.display().to_string())]
            .into_iter()
            .collect();
        let listening = fake.listen_once_started();
        let mut broker = fake.process(&[(START_BROWSER_ENV, "0".into())]);
        broker.start_from(&caller).unwrap();
        let _listener = listening.join().unwrap();
        assert!(broker.running());
        assert!(fake.pid_path.is_file());
        broker.stop().unwrap();
    }

    #[test]
    fn a_readiness_failure_stops_the_broker_it_started() {
        let fake = FakeBroker::new();
        let source = fake.root.resolved().join("unrelated.sqlite3");
        rusqlite::Connection::open(&source)
            .unwrap()
            .execute_batch("CREATE TABLE unrelated (value)")
            .unwrap();
        let caller: Environ = [(BROKER_BIN_ENV.to_owned(), fake.binary.display().to_string())]
            .into_iter()
            .collect();
        let listening = fake.listen_once_started();
        let mut broker = fake.process(&[
            (START_BROWSER_ENV, "1".into()),
            ("FAKE_JOURNAL_SOURCE", source.display().to_string()),
            (
                "FAKE_JOURNAL",
                fake.root
                    .resolved()
                    .join("journal.sqlite3")
                    .display()
                    .to_string(),
            ),
        ]);
        let error = broker.start_from(&caller).unwrap_err();
        let _listener = listening.join().unwrap();
        assert!(error.to_string().contains("journal_events"), "{error}");
        assert!(!broker.running());
        let pid = Pid::from_raw(fake.pid()).unwrap();
        assert_eq!(Err(rustix::io::Errno::SRCH), test_kill_process(pid));
    }
}
