use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use betake_protocol::{
    CommandHello, DebugTrace, EncodeError, FrameDecoder, JsonString, Message, NonEmptyText, Object,
    Outcome, Reply, ReplyError, Request, RequestId, Value, accepted_reply, decode_payload,
    result_reply, welcome_reply,
};
use betake_registry::Operation;

use crate::clock;
use crate::command::{ParsedCommand, Usage};
use crate::install_config;
use crate::session::{agent_session, explicit_vault_session, vault_session};
use crate::text::{Text, text};
use crate::violation::python_detail;

const READ_CHUNK_BYTES: usize = 64 * 1024;
const RANDOM_SOURCE: &str = "/dev/urandom";
const NULL_DEVICE: &str = "/dev/null";
const STARTING_BROKER_PAUSES: [Duration; 6] = [
    Duration::from_millis(25),
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(300),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unreachable {
    #[error(
        "the broker is not running; tell the user, and run the command again once they say it is running"
    )]
    NotRunning,
    #[error(
        "betake may not connect to the broker's socket; tell the user, and run the command again once they say it is fixed"
    )]
    Denied,
    #[error(
        "betake cannot reach the broker; tell the user, and run the command again once they say it is fixed"
    )]
    Other,
    #[error(
        "BETAKE_SOCKET_PATH is not set; tell the user, and run the command again once they say it is fixed"
    )]
    SocketPathUnset,
    #[error(
        "BETAKE_SOCKET_PATH is too long for a socket path; tell the user, and run the command again once they say it is fixed"
    )]
    SocketPathTooLong,
    #[error(
        "the broker closed the connection before the command started; run it again, and tell the user if it closes again"
    )]
    ClosedBeforeStart,
    #[error("betake cannot read {RANDOM_SOURCE} to name the request")]
    NoRandomSource,
}

impl Unreachable {
    pub fn of_connect(error: &io::Error) -> Self {
        match error.raw_os_error() {
            None | Some(libc::ENAMETOOLONG) => Self::SocketPathTooLong,
            Some(
                libc::ENOENT
                | libc::ECONNREFUSED
                | libc::ENOTSOCK
                | libc::ENOTDIR
                | libc::ELOOP
                | libc::EPROTOTYPE,
            ) => Self::NotRunning,
            Some(libc::EACCES | libc::EPERM) => Self::Denied,
            Some(_) => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Succeeded {
    pub request_id: RequestId,
    pub result: Object,
    pub warnings: Vec<Value>,
    pub debug: Option<DebugTrace>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OperationFailure {
    pub code: JsonString,
    pub detail: JsonString,
    pub request_id: Option<RequestId>,
    pub warnings: Vec<Value>,
    pub debug: Option<DebugTrace>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DispatchError {
    Operation(Box<OperationFailure>),
    Local(Text),
}

impl From<Unreachable> for DispatchError {
    fn from(reason: Unreachable) -> Self {
        Self::Local(Text::from(reason.to_string()))
    }
}

#[derive(Debug, thiserror::Error)]
enum Trouble {
    #[error("broker closed the connection")]
    Closed,
    #[error("{}", python_os_error(.0))]
    Os(#[from] io::Error),
    #[error("broker sent an invalid protocol message: {reason}: {detail}")]
    Frame {
        reason: &'static str,
        detail: String,
    },
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

pub fn strerror(error: &io::Error) -> String {
    let shown = error.to_string();
    match error.raw_os_error() {
        Some(code) => shown
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&shown)
            .to_owned(),
        None => shown,
    }
}

fn python_os_error(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {code}] {}", strerror(error)),
        None => error.to_string(),
    }
}

struct Receiver {
    decoder: FrameDecoder,
    messages: VecDeque<Object>,
    chunk: Vec<u8>,
}

impl Receiver {
    fn new() -> Self {
        Self {
            decoder: FrameDecoder::default(),
            messages: VecDeque::new(),
            chunk: vec![0; READ_CHUNK_BYTES],
        }
    }

    fn receive(&mut self, connection: &mut UnixStream) -> Result<Object, Trouble> {
        loop {
            if let Some(message) = self.messages.pop_front() {
                return Ok(message);
            }
            let count = match connection.read(&mut self.chunk) {
                Ok(0) => return Err(Trouble::Closed),
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Trouble::Os(error)),
            };
            let received = self.chunk.get(..count).unwrap_or_default();
            match self.decoder.feed(received) {
                Ok(decoded) => self.messages.extend(decoded),
                Err(violation) => {
                    return Err(Trouble::Frame {
                        reason: violation.reason(),
                        detail: python_detail(&violation),
                    });
                }
            }
        }
    }
}

fn request_id() -> Result<RequestId, Unreachable> {
    let mut bytes = [0_u8; 16];
    File::open(RANDOM_SOURCE)
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| Unreachable::NoRandomSource)?;
    let [
        b0,
        b1,
        b2,
        b3,
        b4,
        b5,
        b6,
        b7,
        b8,
        b9,
        b10,
        b11,
        b12,
        b13,
        b14,
        b15,
    ] = bytes;
    let (b6, b8) = ((b6 & 0x0f) | 0x40, (b8 & 0x3f) | 0x80);
    let id = format!(
        "{b0:02x}{b1:02x}{b2:02x}{b3:02x}-{b4:02x}{b5:02x}-{b6:02x}{b7:02x}-{b8:02x}{b9:02x}-{b10:02x}{b11:02x}{b12:02x}{b13:02x}{b14:02x}{b15:02x}"
    );
    RequestId::new(&JsonString::from(id)).map_err(|_| Unreachable::NoRandomSource)
}

fn json_string(text: &Text) -> Option<JsonString> {
    let mut json = String::from("{\"s\":\"");
    for unit in text.units() {
        json.push_str(&format!("\\u{unit:04x}"));
    }
    json.push_str("\"}");
    match decode_payload(json.as_bytes()).ok()?.get("s") {
        Some(Value::String(string)) => Some(string.clone()),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn os_json_string(value: &OsString) -> Option<JsonString> {
    json_string(&Text::from_os_bytes(value.as_bytes()))
}

fn session() -> Option<JsonString> {
    os_json_string(&agent_session()?.value)
}

fn vault_session_for(operation: Operation) -> Option<JsonString> {
    if matches!(
        operation,
        Operation::PageCaptureSecret | Operation::PageCaptureReveal | Operation::PageCaptureEnd
    ) {
        os_json_string(&vault_session())
    } else if operation == Operation::PageFillSecret {
        explicit_vault_session().as_ref().and_then(os_json_string)
    } else {
        None
    }
}

pub fn stderr_discarded() -> Option<bool> {
    let stderr = File::from(io::stderr().as_fd().try_clone_to_owned().ok()?)
        .metadata()
        .ok()?;
    let null = std::fs::metadata(NULL_DEVICE).ok()?;
    Some((stderr.dev(), stderr.ino()) == (null.dev(), null.ino()))
}

fn socket_path() -> Result<OsString, Unreachable> {
    install_config::resolve_socket_path().ok_or(Unreachable::SocketPathUnset)
}

fn broker_may_be_starting(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::ENOENT | libc::ECONNREFUSED)
    )
}

fn connect(
    mut open: impl FnMut() -> io::Result<UnixStream>,
    mut pause: impl FnMut(Duration),
) -> Result<UnixStream, Unreachable> {
    for length in STARTING_BROKER_PAUSES {
        match open() {
            Err(error) if broker_may_be_starting(&error) => pause(length),
            opened => return opened.map_err(|error| Unreachable::of_connect(&error)),
        }
    }
    open().map_err(|error| Unreachable::of_connect(&error))
}

struct Exchange {
    request_id: RequestId,
    request_sent: bool,
}

impl Exchange {
    fn run(
        &mut self,
        connection: &mut UnixStream,
        command: &ParsedCommand,
        hello: &CommandHello,
    ) -> Result<Result<Succeeded, OperationFailure>, Trouble> {
        let mut receiver = Receiver::new();
        connection.write_all(&hello.encode()?)?;
        let welcome = receiver.receive(connection)?;
        if let Reply::Error(error) = welcome_reply(&welcome)? {
            return Ok(Err(OperationFailure {
                code: error.code.text(),
                detail: error.detail,
                request_id: None,
                warnings: Vec::new(),
                debug: None,
            }));
        }
        let request = Request {
            request_id: self.request_id.clone(),
            operation: NonEmptyText::new(command.operation.name())
                .ok_or(ReplyError::MalformedError)?,
            arguments: command.arguments.clone(),
            debug: command.debug,
        };
        connection.write_all(&request.encode()?)?;
        self.request_sent = true;
        let refused = |error: betake_protocol::ErrorReply, request_id: &RequestId| {
            Ok(Err(OperationFailure {
                code: error.code.text(),
                detail: error.detail,
                request_id: Some(request_id.clone()),
                warnings: Vec::new(),
                debug: None,
            }))
        };
        let accepted = receiver.receive(connection)?;
        if let Reply::Error(error) = accepted_reply(&accepted, &self.request_id)? {
            return refused(error, &self.request_id);
        }
        let terminal = receiver.receive(connection)?;
        let result = match result_reply(&terminal, &self.request_id)? {
            Reply::Error(error) => return refused(error, &self.request_id),
            Reply::Message(result) => result,
        };
        let warnings = match terminal.get("warnings") {
            Some(Value::Array(warnings)) => warnings.clone(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Object(_),
            )
            | None => Vec::new(),
        };
        Ok(match result.outcome {
            Outcome::Succeeded(fields) => Ok(Succeeded {
                request_id: self.request_id.clone(),
                result: fields,
                warnings,
                debug: result.debug,
            }),
            Outcome::Failed(failure) => Err(OperationFailure {
                code: failure.code.text(),
                detail: failure.detail.text().clone(),
                request_id: Some(self.request_id.clone()),
                warnings,
                debug: result.debug,
            }),
        })
    }
}

pub fn dispatch_to(
    path: &Path,
    command: &ParsedCommand,
    usage: &Usage,
) -> Result<Succeeded, DispatchError> {
    let hello = CommandHello {
        session: session(),
        vault_session: vault_session_for(command.operation),
        skill_hash: usage.skill_hash.clone(),
        stderr_discarded: stderr_discarded(),
    };
    let mut exchange = Exchange {
        request_id: request_id()?,
        request_sent: false,
    };
    let mut connection = connect(|| UnixStream::connect(path), clock::pause)?;
    match exchange.run(&mut connection, command, &hello) {
        Ok(Ok(succeeded)) => Ok(succeeded),
        Ok(Err(failure)) => Err(DispatchError::Operation(Box::new(failure))),
        Err(trouble) if exchange.request_sent => Err(DispatchError::Local(text!(
            trouble.to_string(),
            "; request_id=",
            exchange.request_id.as_str()
        ))),
        Err(Trouble::Closed | Trouble::Os(_)) => Err(Unreachable::ClosedBeforeStart.into()),
        Err(trouble @ (Trouble::Frame { .. } | Trouble::Reply(_) | Trouble::Encode(_))) => {
            Err(DispatchError::Local(Text::from(trouble.to_string())))
        }
    }
}

pub fn dispatch(command: &ParsedCommand, usage: &Usage) -> Result<Succeeded, DispatchError> {
    let path = socket_path()?;
    dispatch_to(Path::new(&path), command, usage)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use super::{
        STARTING_BROKER_PAUSES, Unreachable, connect, json_string, python_os_error, request_id,
    };
    use crate::text::Text;

    #[test]
    fn each_connect_failure_has_its_line() {
        for (code, expected) in [
            (libc::ENOENT, Unreachable::NotRunning),
            (libc::ECONNREFUSED, Unreachable::NotRunning),
            (libc::ENOTSOCK, Unreachable::NotRunning),
            (libc::ENOTDIR, Unreachable::NotRunning),
            (libc::ELOOP, Unreachable::NotRunning),
            (libc::EPROTOTYPE, Unreachable::NotRunning),
            (libc::EACCES, Unreachable::Denied),
            (libc::EPERM, Unreachable::Denied),
            (libc::ENAMETOOLONG, Unreachable::SocketPathTooLong),
            (libc::EIO, Unreachable::Other),
        ] {
            assert_eq!(
                expected,
                Unreachable::of_connect(&io::Error::from_raw_os_error(code))
            );
        }
        assert_eq!(
            Unreachable::SocketPathTooLong,
            Unreachable::of_connect(&io::Error::new(io::ErrorKind::InvalidInput, "too long"))
        );
    }

    fn connected_after(failures: &[i32]) -> (Result<(), Unreachable>, Vec<Duration>) {
        let mut failures = failures.iter();
        let mut paused = Vec::new();
        let connected = connect(
            || match failures.next() {
                Some(code) => Err(io::Error::from_raw_os_error(*code)),
                None => UnixStream::pair().map(|(near, _)| near),
            },
            |length| paused.push(length),
        );
        (connected.map(drop), paused)
    }

    #[test]
    fn a_broker_that_starts_within_the_pauses_is_reached() {
        assert_eq!((Ok(()), Vec::new()), connected_after(&[]));
        assert_eq!(
            (Ok(()), STARTING_BROKER_PAUSES[..2].to_vec()),
            connected_after(&[libc::ECONNREFUSED, libc::ENOENT])
        );
        assert_eq!(
            (Ok(()), STARTING_BROKER_PAUSES.to_vec()),
            connected_after(&[libc::ENOENT; STARTING_BROKER_PAUSES.len()])
        );
    }

    #[test]
    fn a_broker_that_never_starts_is_given_up_within_a_second() {
        let (connected, paused) =
            connected_after(&[libc::ENOENT; STARTING_BROKER_PAUSES.len() + 1]);
        assert_eq!(Err(Unreachable::NotRunning), connected);
        assert_eq!(STARTING_BROKER_PAUSES.to_vec(), paused);
        assert!(paused.iter().sum::<Duration>() < Duration::from_secs(1));
    }

    #[test]
    fn a_failure_no_starting_broker_gives_is_told_at_once() {
        for (code, expected) in [
            (libc::ENOTSOCK, Unreachable::NotRunning),
            (libc::ENOTDIR, Unreachable::NotRunning),
            (libc::ELOOP, Unreachable::NotRunning),
            (libc::EACCES, Unreachable::Denied),
            (libc::ENAMETOOLONG, Unreachable::SocketPathTooLong),
            (libc::EIO, Unreachable::Other),
        ] {
            assert_eq!((Err(expected), Vec::new()), connected_after(&[code]));
        }
    }

    #[test]
    fn an_os_error_reads_as_python_prints_it() {
        let shown = python_os_error(&io::Error::from_raw_os_error(libc::EPIPE));
        assert_eq!(format!("[Errno {}] Broken pipe", libc::EPIPE), shown);
    }

    #[test]
    fn request_ids_are_canonical_version_four_uuids() {
        let id = request_id().unwrap();
        let groups: Vec<&str> = id.as_str().split('-').collect();
        assert_eq!(
            vec![8, 4, 4, 4, 12],
            groups.iter().map(|group| group.len()).collect::<Vec<_>>()
        );
        assert!(groups[2].starts_with('4'));
        assert!(matches!(groups[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(id, request_id().unwrap());
    }

    #[test]
    fn a_session_keeps_bytes_that_are_not_utf8() {
        let session = json_string(&Text::from_os_bytes(b"s\xff")).unwrap();
        assert_eq!(&[0x73, 0xdcff], session.units());
    }
}
