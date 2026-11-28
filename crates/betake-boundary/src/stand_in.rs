use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, bind, socket};

use crate::clock::{self, seconds};
use crate::frames::encode;
use crate::json::{self, Value};

const SOCKET_VARIABLE: &str = "BETAKE_SOCKET_PATH";
const RECEIVE_BYTES: usize = 65536;

#[derive(Debug, thiserror::Error)]
pub enum StandInError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Usage(String),
}

fn socket_path() -> Result<PathBuf, StandInError> {
    std::env::var_os(SOCKET_VARIABLE)
        .map(PathBuf::from)
        .ok_or_else(|| StandInError::Usage(format!("{SOCKET_VARIABLE} is unset")))
}

fn read_exactly(connection: &mut UnixStream, size: usize) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; size];
    connection.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn replay(case: &Path, stdout: &Path) -> Result<u8, StandInError> {
    let text = std::fs::read_to_string(case)?;
    let data = json::parse(&text).map_err(|error| StandInError::Usage(error.to_string()))?;
    let mut connection = UnixStream::connect(socket_path()?)?;
    let steps = data
        .get("connections")
        .and_then(Value::items)
        .and_then(|connections| connections.first())
        .and_then(Value::items)
        .cloned()
        .unwrap_or_default();
    for step in steps {
        let receive = step.get("receive").cloned().unwrap_or(Value::Null);
        let frame = encode(&receive).map_err(|error| StandInError::Usage(error.to_string()))?;
        connection.write_all(&frame)?;
        for _ in step
            .get("send")
            .and_then(Value::items)
            .into_iter()
            .flatten()
        {
            let prefix = read_exactly(&mut connection, 4)?;
            let mut length = [0; 4];
            length.copy_from_slice(&prefix);
            read_exactly(
                &mut connection,
                usize::try_from(u32::from_be_bytes(length)).unwrap_or(0),
            )?;
        }
    }
    io::stdout().write_all(&std::fs::read(stdout)?)?;
    Ok(0)
}

fn hello(skill_hash: &str) -> Result<u8, StandInError> {
    let mut connection = UnixStream::connect(socket_path()?)?;
    let message = Value::object([
        ("type", Value::text("hello")),
        ("skill_hash", Value::text(skill_hash)),
    ]);
    connection
        .write_all(&encode(&message).map_err(|error| StandInError::Usage(error.to_string()))?)?;
    let mut rest = Vec::new();
    let _ = connection.read_to_end(&mut rest);
    Ok(0)
}

struct BrokerOptions {
    pause: Duration,
    exit_status: Option<u8>,
    linger: Duration,
    greeting: Vec<u8>,
}

fn serve(options: &BrokerOptions) -> Result<u8, StandInError> {
    let path = socket_path()?;
    if let Some(parent) = path.parent() {
        std::fs::DirBuilder::new().mode(0o700).create(parent)?;
    }
    let server = UnixListener::bind(&path)?;
    clock::sleep(options.pause);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (mut connection, _) = server.accept()?;
        let mut frame = vec![0; RECEIVE_BYTES];
        let read = connection.read(&mut frame)?;
        if read > 0 {
            connection.write_all(frame.get(..read).unwrap_or_default())?;
            if let Some(status) = options.exit_status {
                return Ok(status);
            }
        } else {
            connection.write_all(&options.greeting)?;
            clock::sleep(options.linger);
        }
    }
}

fn replace_socket(replace: bool) -> Result<u8, StandInError> {
    let path = socket_path()?;
    if replace {
        std::fs::remove_file(&path)?;
        let unbound =
            socket(AddressFamily::UNIX, SocketType::STREAM, None).map_err(io::Error::from)?;
        bind(
            &unbound,
            &SocketAddrUnix::new(&path).map_err(io::Error::from)?,
        )
        .map_err(io::Error::from)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(1)
}

fn number(value: Option<&OsString>) -> Result<f64, StandInError> {
    value
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| StandInError::Usage("expected a number of seconds".to_owned()))
}

pub fn main(arguments: &[OsString]) -> Result<u8, StandInError> {
    let usage = || {
        StandInError::Usage("usage: betake-boundary stand-in cli CASE STDOUT | hello HASH | broker PAUSE EXIT LINGER GREETING | socket keep|replace".to_owned())
    };
    let (command, rest) = arguments.split_first().ok_or_else(usage)?;
    match (command.to_str(), rest) {
        (Some("cli"), [case, stdout]) => replay(Path::new(case), Path::new(stdout)),
        (Some("hello"), [hash]) => hello(&hash.to_string_lossy()),
        (Some("broker"), [pause, exit_status, linger, greeting]) => serve(&BrokerOptions {
            pause: seconds(number(Some(pause))?),
            exit_status: exit_status.to_str().and_then(|status| status.parse().ok()),
            linger: seconds(number(Some(linger))?),
            greeting: greeting.as_encoded_bytes().to_vec(),
        }),
        (Some("socket"), [mode]) => replace_socket(mode == "replace"),
        _ => Err(usage()),
    }
}
