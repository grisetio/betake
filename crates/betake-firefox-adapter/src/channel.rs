use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use betake_adapter_protocol::Bytes;
use betake_firefox::wire::command::{Command as FirefoxCommand, Request as FirefoxRequest};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::event::Event as FirefoxEvent;
use betake_firefox::wire::ids::RequestId as FirefoxRequestId;
use betake_firefox::wire::json::{Json as WireJson, Object as WireObject};
use betake_protocol::Object;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixSocket, UnixStream};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::extension_wire::{
    CHANNEL_NAME, Frame, FrameDecoder, FromExtension, HelloRefusal, WireError,
    decode_binary_header, decode_message, decode_object, encode_request, negotiate_version,
    refused, welcome,
};

const UNIX_PATH_LIMIT: usize = 104;
const DIRECTORY_ATTEMPTS: usize = 16;
const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;
const ACCEPTED_CONNECTIONS: u32 = 1;
const SOCKET_SUFFIX_BYTES: usize = "/betake-00000000/".len() + CHANNEL_NAME.len();

pub fn default_channel_parent() -> PathBuf {
    let preferred = std::env::temp_dir();
    if preferred.as_os_str().len() + SOCKET_SUFFIX_BYTES < UNIX_PATH_LIMIT {
        preferred
    } else {
        PathBuf::from("/tmp")
    }
}

#[derive(Debug)]
pub struct ChannelListener {
    directory: PathBuf,
    listener: UnixListener,
}

impl ChannelListener {
    pub fn open(parent: &Path) -> io::Result<Self> {
        let directory = private_directory(parent)?;
        match bind(&directory.join(CHANNEL_NAME)) {
            Ok(listener) => Ok(Self {
                directory,
                listener,
            }),
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                Err(error)
            }
        }
    }

    pub fn path(&self) -> PathBuf {
        self.directory.join(CHANNEL_NAME)
    }

    pub async fn accept(&self) -> io::Result<UnixStream> {
        self.listener.accept().await.map(|(stream, _)| stream)
    }
}

impl Drop for ChannelListener {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn private_directory(parent: &Path) -> io::Result<PathBuf> {
    let mut random = File::open("/dev/urandom")?;
    for _ in 0..DIRECTORY_ATTEMPTS {
        let mut suffix = [0; 4];
        random.read_exact(&mut suffix)?;
        let directory = parent.join(format!("betake-{:08x}", u32::from_be_bytes(suffix)));
        match DirBuilder::new().mode(DIRECTORY_MODE).create(&directory) {
            Ok(()) => {
                fs::set_permissions(&directory, Permissions::from_mode(DIRECTORY_MODE))?;
                return Ok(directory);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn bind(path: &Path) -> io::Result<UnixListener> {
    if path.as_os_str().len() >= UNIX_PATH_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the channel path is too long for a Unix socket",
        ));
    }
    let socket = UnixSocket::new_stream()?;
    socket.bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE))?;
    socket.listen(ACCEPTED_CONNECTIONS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerFailure {
    Unidentified,
    WrongPeer,
}

pub fn verify_peer(stream: &UnixStream, expected_pid: Option<u32>) -> Result<(), PeerFailure> {
    let cred = stream.peer_cred().map_err(|_| PeerFailure::Unidentified)?;
    let Some(peer_pid) = cred.pid().and_then(|pid| u32::try_from(pid).ok()) else {
        return Err(PeerFailure::Unidentified);
    };
    let expected_uid = rustix::process::geteuid().as_raw();
    if cred.uid() != expected_uid || Some(peer_pid) != expected_pid {
        return Err(PeerFailure::WrongPeer);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeFailure {
    Malformed,
    NoValidHello,
    NoCommonVersion,
}

pub async fn handshake(stream: &mut UnixStream) -> Result<FrameDecoder, HandshakeFailure> {
    let mut decoder = FrameDecoder::default();
    let hello = loop {
        match decoder.next_frame() {
            Ok(Some(Frame::Message(body))) => break body,
            Ok(Some(Frame::Binary { .. })) => return Err(HandshakeFailure::NoValidHello),
            Ok(None) => {}
            Err(_) => return Err(HandshakeFailure::Malformed),
        }
        match stream.read_buf(decoder.buffer_mut()).await {
            Ok(0) | Err(_) => return Err(HandshakeFailure::Malformed),
            Ok(_) => {}
        }
    };
    let hello = decode_object(&hello).map_err(|_| HandshakeFailure::Malformed)?;
    let (reply, outcome) = match negotiate_version(&hello) {
        Ok(version) => (welcome(version), Ok(decoder)),
        Err(HelloRefusal::NoValidHello) => (refused(), Err(HandshakeFailure::NoValidHello)),
        Err(HelloRefusal::NoCommonVersion) => (refused(), Err(HandshakeFailure::NoCommonVersion)),
    };
    let reply = reply.map_err(|_| HandshakeFailure::Malformed)?;
    stream
        .write_all(&reply)
        .await
        .map_err(|_| HandshakeFailure::Malformed)?;
    outcome
}

pub type Reply = Result<WireJson, ExtensionError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    Lost,
    Wire(WireError),
}

#[derive(Debug)]
pub struct Pending {
    channel: Rc<ExtensionChannel>,
    id: i64,
    reply: oneshot::Receiver<Reply>,
}

impl Pending {
    pub fn reply(&mut self) -> &mut oneshot::Receiver<Reply> {
        &mut self.reply
    }

    pub fn channel(&self) -> &Rc<ExtensionChannel> {
        &self.channel
    }

    pub fn abandon(&self) {
        self.channel.forget(self.id);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abandon();
    }
}

#[derive(Debug)]
pub struct ExtensionChannel {
    frames: RefCell<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    pending: RefCell<BTreeMap<i64, oneshot::Sender<Reply>>>,
    last_id: Cell<i64>,
    closed: Notify,
}

#[derive(Debug)]
pub struct ChannelReader {
    half: OwnedReadHalf,
    decoder: FrameDecoder,
}

impl ExtensionChannel {
    pub fn establish(stream: UnixStream, decoder: FrameDecoder) -> (Rc<Self>, ChannelReader) {
        let (read, write) = stream.into_split();
        let (frames, queued) = mpsc::unbounded_channel();
        let channel = Rc::new(Self {
            frames: RefCell::new(Some(frames)),
            pending: RefCell::new(BTreeMap::new()),
            last_id: Cell::new(0),
            closed: Notify::new(),
        });
        tokio::task::spawn_local(write_frames(write, queued, Rc::clone(&channel)));
        (
            channel,
            ChannelReader {
                half: read,
                decoder,
            },
        )
    }

    pub fn is_open(&self) -> bool {
        self.frames.borrow().is_some()
    }

    pub fn request(self: &Rc<Self>, method: &str, params: Object) -> Result<Pending, CallError> {
        let id = self.last_id.get() + 1;
        let frame = encode_request(id, method, params).map_err(CallError::Wire)?;
        self.send_frame(id, frame)
    }

    pub fn request_command(
        self: &Rc<Self>,
        command: &FirefoxCommand,
    ) -> Result<Pending, CallError> {
        self.request_command_with_timeout(command, None)
    }

    pub fn request_command_with_timeout(
        self: &Rc<Self>,
        command: &FirefoxCommand,
        timeout_ms: Option<u64>,
    ) -> Result<Pending, CallError> {
        let id = self.last_id.get() + 1;
        let request_id = u64::try_from(id)
            .ok()
            .and_then(FirefoxRequestId::new)
            .ok_or(CallError::Wire(WireError::TooLarge))?;
        let frame = FirefoxRequest {
            id: request_id,
            command: command.clone(),
            timeout_ms,
        }
        .encode()
        .map_err(|_| CallError::Wire(WireError::TooLarge))?;
        self.send_frame(id, frame)
    }

    fn send_frame(self: &Rc<Self>, id: i64, frame: Vec<u8>) -> Result<Pending, CallError> {
        let frames = self.frames.borrow();
        let frames = frames.as_ref().ok_or(CallError::Lost)?;
        let (resolve, reply) = oneshot::channel();
        frames.send(frame).map_err(|_| CallError::Lost)?;
        self.last_id.set(id);
        self.pending.borrow_mut().insert(id, resolve);
        Ok(Pending {
            channel: Rc::clone(self),
            id,
            reply,
        })
    }

    pub fn forget(&self, id: i64) {
        self.pending.borrow_mut().remove(&id);
    }

    fn resolve(&self, id: i64, reply: Reply) {
        let waiting = self.pending.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            let _ = waiting.send(reply);
        }
    }

    pub fn close(&self) {
        self.frames.borrow_mut().take();
        self.pending.borrow_mut().clear();
        self.closed.notify_waiters();
    }
}

async fn write_frames(
    mut half: OwnedWriteHalf,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    channel: Rc<ExtensionChannel>,
) {
    while let Some(frame) = queued.recv().await {
        if half.write_all(&frame).await.is_err() {
            channel.close();
            return;
        }
    }
}

impl ChannelReader {
    pub async fn run(
        mut self,
        channel: &ExtensionChannel,
        mut on_event: impl FnMut(FirefoxEvent),
        mut on_binary: impl FnMut(WireObject, Bytes),
    ) {
        self.pump(channel, &mut on_event, &mut on_binary).await;
        channel.close();
    }

    async fn pump(
        &mut self,
        channel: &ExtensionChannel,
        on_event: &mut impl FnMut(FirefoxEvent),
        on_binary: &mut impl FnMut(WireObject, Bytes),
    ) {
        loop {
            loop {
                match self.decoder.next_frame() {
                    Ok(Some(Frame::Message(body))) => match decode_message(&body) {
                        Ok(FromExtension::Response { id, outcome }) => channel.resolve(id, outcome),
                        Ok(FromExtension::Event(event)) => on_event(event),
                        Ok(FromExtension::Ignored) => {}
                        Err(_) => return,
                    },
                    Ok(Some(Frame::Binary { header, payload })) => {
                        match decode_binary_header(&header) {
                            Ok(header) => on_binary(header, payload),
                            Err(_) => return,
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            if !channel.is_open() {
                return;
            }
            tokio::select! {
                read = self.half.read_buf(self.decoder.buffer_mut()) => match read {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                },
                () = channel.closed.notified() => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::extension_wire::encode_message;

    use super::*;

    async fn answer_to(hello: &[u8]) -> (Result<(), HandshakeFailure>, Vec<u8>) {
        let (mut adapter, mut browser) = UnixStream::pair().unwrap();
        browser
            .write_all(&encode_message(hello).unwrap())
            .await
            .unwrap();
        let outcome = handshake(&mut adapter).await.map(|_| ());
        drop(adapter);
        let mut answer = Vec::new();
        browser.read_to_end(&mut answer).await.unwrap();
        (outcome, answer)
    }

    #[tokio::test]
    async fn a_hello_is_welcomed_or_refused_with_the_versions_spoken_here() {
        let (outcome, answer) =
            answer_to(br#"{"type":"hello","protocol":"betake-firefox","versions":[1]}"#).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            answer,
            encode_message(br#"{"type":"welcome","version":1}"#).unwrap()
        );

        let (outcome, answer) =
            answer_to(br#"{"type":"hello","protocol":"betake-firefox","versions":[2]}"#).await;
        assert_eq!(outcome, Err(HandshakeFailure::NoCommonVersion));
        assert_eq!(
            answer,
            encode_message(br#"{"type":"refused","versions":[1]}"#).unwrap()
        );

        let (outcome, answer) = answer_to(br#"{"type":"hello","versions":[1]}"#).await;
        assert_eq!(outcome, Err(HandshakeFailure::NoValidHello));
        assert_eq!(
            answer,
            encode_message(br#"{"type":"refused","versions":[1]}"#).unwrap()
        );
    }
}
