use std::io::{self, Write};
use std::net::Shutdown;

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, bind, socket};

use super::cases::{Reply, Step};
use crate::clock;
use crate::frames::{
    EncodeError, FrameError, FrameReader, ReadError, decode_payload, encode, strerror, timed_out,
};
use crate::json::{JsonError, Value};

pub const REQUEST_ID: &str = "<request-id>";
const CHUNK_PAUSE: Duration = Duration::from_millis(20);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
const CONVERSATION_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Payload(Vec<u8>),
    Problem(String),
}

pub fn refuse_at(path: &Path) -> io::Result<()> {
    let unbound = socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    bind(&unbound, &SocketAddrUnix::new(path)?)?;
    Ok(())
}

#[derive(Default)]
pub struct Event {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Event {
    pub fn set(&self) {
        if let Ok(mut set) = self.set.lock() {
            *set = true;
            self.changed.notify_all();
        }
    }

    pub fn wait(&self, timeout: Duration) -> bool {
        let Ok(set) = self.set.lock() else {
            return false;
        };
        self.changed
            .wait_timeout_while(set, timeout, |set| !*set)
            .is_ok_and(|(set, _)| *set)
    }
}

enum Lookup {
    Named(Option<String>),
    Fatal,
}

fn request_id(payload: &[u8]) -> Lookup {
    match decode_payload(payload) {
        Ok(message) => Lookup::Named(
            message
                .get("request_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ),
        Err(FrameError::Refused(JsonError::DigitLimit)) => Lookup::Fatal,
        Err(_) => Lookup::Named(None),
    }
}

fn substituted(value: &Value, request_id: &str) -> Value {
    match value {
        Value::Str(text) if text.as_str() == Some(REQUEST_ID) => Value::text(request_id),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), substituted(item, request_id)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substituted(item, request_id))
                .collect(),
        ),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) => {
            value.clone()
        }
    }
}

pub fn reply_stream(replies: &[Reply], request_id: Option<&str>) -> Result<Vec<u8>, EncodeError> {
    let mut stream = Vec::new();
    for reply in replies {
        match reply {
            Reply::Raw(bytes) => stream.extend_from_slice(bytes),
            Reply::Message(message) => {
                let message =
                    request_id.map_or_else(|| message.clone(), |id| substituted(message, id));
                stream.extend(encode(&message)?);
            }
        }
    }
    Ok(stream)
}

fn chunks<'a>(stream: &'a [u8], sizes: &[usize]) -> Vec<&'a [u8]> {
    let mut pieces = Vec::new();
    let mut offset = 0;
    for size in sizes {
        if offset >= stream.len() {
            break;
        }
        pieces.push(
            stream
                .get(offset..(offset + size).min(stream.len()))
                .unwrap_or_default(),
        );
        offset += size;
    }
    if offset < stream.len() {
        pieces.push(stream.get(offset..).unwrap_or_default());
    }
    pieces
}

struct Shared {
    script: Vec<Vec<Step>>,
    timeout: Duration,
    connections: Mutex<Vec<Arc<Mutex<Vec<Received>>>>>,
    finished: Mutex<Vec<mpsc::Receiver<()>>>,
    hanging: Arc<Event>,
    stopped: AtomicBool,
}

pub struct FakeBroker {
    shared: Arc<Shared>,
    wake: io::PipeWriter,
    accepting: Option<JoinHandle<()>>,
}

impl FakeBroker {
    pub fn start(path: &Path, script: Vec<Vec<Step>>, timeout: Duration) -> io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        let (waking, wake) = io::pipe()?;
        let shared = Arc::new(Shared {
            script,
            timeout,
            connections: Mutex::new(Vec::new()),
            finished: Mutex::new(Vec::new()),
            hanging: Arc::new(Event::default()),
            stopped: AtomicBool::new(false),
        });
        let accepting = {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || accept(&shared, &listener, &waking))
        };
        Ok(Self {
            shared,
            wake,
            accepting: Some(accepting),
        })
    }

    pub fn hanging(&self) -> Arc<Event> {
        Arc::clone(&self.shared.hanging)
    }

    pub fn finish(mut self) -> Vec<Vec<Received>> {
        self.shared.stopped.store(true, Ordering::SeqCst);
        let _ = self.wake.write_all(b"x");
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
        let finished = self
            .shared
            .finished
            .lock()
            .map(|mut finished| std::mem::take(&mut *finished))
            .unwrap_or_default();
        for done in finished {
            let _ = done.recv_timeout(self.shared.timeout);
        }
        self.shared
            .connections
            .lock()
            .map(|connections| {
                connections
                    .iter()
                    .map(|received| {
                        received
                            .lock()
                            .map(|received| received.clone())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn accept(shared: &Arc<Shared>, listener: &UnixListener, waking: &io::PipeReader) {
    let timeout = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: i64::try_from(ACCEPT_POLL.as_nanos()).unwrap_or(0),
    };
    while !shared.stopped.load(Ordering::SeqCst) {
        let mut ready = [
            PollFd::new(listener, PollFlags::IN),
            PollFd::new(waking, PollFlags::IN),
        ];
        if poll(&mut ready, Some(&timeout)).is_err() {
            continue;
        }
        let connection = match listener.accept() {
            Ok((connection, _)) => connection,
            Err(_) => continue,
        };
        let received = Arc::new(Mutex::new(Vec::new()));
        let steps = {
            let Ok(mut connections) = shared.connections.lock() else {
                return;
            };
            let steps = shared
                .script
                .get(connections.len())
                .cloned()
                .unwrap_or_default();
            connections.push(Arc::clone(&received));
            steps
        };
        let (done, finished) = mpsc::channel();
        if let Ok(mut all) = shared.finished.lock() {
            all.push(finished);
        }
        let shared = Arc::clone(shared);
        std::thread::spawn(move || {
            converse(&shared, connection, &steps, &received);
            let _ = done.send(());
        });
    }
}

fn record(received: &Mutex<Vec<Received>>, item: Received) {
    if let Ok(mut received) = received.lock() {
        received.push(item);
    }
}

enum Ended {
    Read(ReadError),
    Write(io::Error),
    Fatal,
}

fn converse(
    shared: &Shared,
    connection: UnixStream,
    steps: &[Step],
    received: &Mutex<Vec<Received>>,
) {
    let limit = shared.timeout + CONVERSATION_GRACE;
    if connection.set_nonblocking(false).is_err()
        || connection.set_read_timeout(Some(limit)).is_err()
        || connection.set_write_timeout(Some(limit)).is_err()
    {
        return;
    }
    let mut hanging = false;
    let ended = talk(shared, &connection, steps, received, &mut hanging);
    let problem = match ended {
        Ok(()) | Err(Ended::Fatal) => None,
        Err(Ended::Read(ReadError::Frame(error))) => Some(format!("invalid frame: {error}")),
        Err(Ended::Read(ReadError::Io(error)) | Ended::Write(error)) if timed_out(&error) => {
            Some("the binary kept the connection open past the time limit".to_owned())
        }
        Err(Ended::Read(ReadError::Io(error)) | Ended::Write(error))
            if error.kind() == io::ErrorKind::ConnectionReset && hanging =>
        {
            None
        }
        Err(Ended::Read(ReadError::Io(error)) | Ended::Write(error)) => {
            Some(format!("connection failed: {}", strerror(&error)))
        }
    };
    if let Some(problem) = problem {
        record(received, Received::Problem(problem));
    }
}

fn talk(
    shared: &Shared,
    connection: &UnixStream,
    steps: &[Step],
    received: &Mutex<Vec<Received>>,
    hanging: &mut bool,
) -> Result<(), Ended> {
    let mut reader = FrameReader::new(connection);
    let mut named: Option<String> = None;
    for step in steps {
        let Some(payload) = reader.read().map_err(Ended::Read)? else {
            return Ok(());
        };
        record(received, Received::Payload(payload.clone()));
        match request_id(&payload) {
            Lookup::Fatal => return Err(Ended::Fatal),
            Lookup::Named(Some(id)) if !id.is_empty() => named = Some(id),
            Lookup::Named(_) => {}
        }
        let stream = reply_stream(&step.send, named.as_deref()).map_err(|error| match error {
            EncodeError::Frame(error) => Ended::Read(ReadError::Frame(error)),
            EncodeError::Json(_) => Ended::Fatal,
        })?;
        for (number, piece) in chunks(&stream, &step.chunks).into_iter().enumerate() {
            if number > 0 {
                clock::sleep(CHUNK_PAUSE);
            }
            let mut writer = connection;
            writer.write_all(piece).map_err(Ended::Write)?;
        }
        if step.hang {
            *hanging = true;
            shared.hanging.set();
            break;
        }
    }
    if !*hanging {
        let _ = connection.shutdown(Shutdown::Write);
    }
    while let Some(payload) = reader.read().map_err(Ended::Read)? {
        record(received, Received::Payload(payload));
    }
    Ok(())
}
