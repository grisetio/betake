use std::collections::VecDeque;
use std::rc::Rc;

use betake_core::{
    AdmissionError, Command, Deadline, SessionError as SessionRule, SessionId, SessionValue, wire,
};
use betake_journal::SkillHash;
use betake_protocol::{
    Accepted, ErrorReply, Failure, FrameDecoder, Hello, Message, Minor, NonEmptyText, Object,
    ProtocolRange, Refusal, Request, RequestError, SessionError, Welcome, admit, encode_frame,
    ensure_operation_available, negotiate,
};
use betake_registry::{ArgumentName, CommonOption, Operation};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::broker::{Admitted, Broker};
use crate::failure::wire_code;
use crate::race::{First, first};
use crate::requests::Recorded;
use crate::usage::ClientUsage;

const READ_BYTES: usize = 64 * 1024;

enum Stop {
    PeerGone,
    Refused(Box<Refusal>),
    Failed(AdmissionError),
}

impl<Error: Into<Refusal>> From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Refused(Box::new(error.into()))
    }
}

struct Messages {
    decoder: FrameDecoder,
    pending: VecDeque<Object>,
    closing: watch::Receiver<bool>,
}

impl Messages {
    async fn receive(&mut self, stream: &mut UnixStream) -> Result<Object, Stop> {
        let mut buffer = vec![0; READ_BYTES];
        loop {
            if let Some(message) = self.pending.pop_front() {
                return Ok(message);
            }
            let closing = self.closing.wait_for(|closing| *closing);
            let read = match first(stream.read(&mut buffer), closing).await {
                First::Left(Ok(read)) if read > 0 => read,
                First::Left(Ok(_) | Err(_)) | First::Right(_) => return Err(Stop::PeerGone),
            };
            let received = buffer.get(..read).unwrap_or_default();
            self.pending.extend(self.decoder.feed(received)?);
        }
    }
}

async fn send(stream: &mut UnixStream, message: &impl Message) -> Result<(), Stop> {
    let frame = encode_frame(&message.to_object()).map_err(|_| Stop::PeerGone)?;
    stream.write_all(&frame).await.map_err(|_| Stop::PeerGone)
}

fn session_of(hello: &Hello) -> Result<SessionId, Stop> {
    let value = hello
        .session
        .as_ref()
        .map(|session| SessionValue::new(session.as_str()))
        .transpose()
        .map_err(|rule| match rule {
            SessionRule::Empty => SessionError::Empty,
            SessionRule::TooLong => SessionError::TooLong,
            SessionRule::NotPrintable => SessionError::NotPrintable,
        })?;
    Ok(SessionId::for_session(value.as_ref()))
}

fn admitted(broker: &Broker, request: &Request, minor: &Minor) -> Result<Admitted, Stop> {
    let operation = request
        .operation
        .text()
        .to_utf8()
        .and_then(|name| Operation::named(&name));
    let Some(operation) = operation else {
        if request.debug {
            return Err(RequestError::DebugUnavailable.into());
        }
        return Ok(
            match ensure_operation_available(request.operation.text(), minor, |_| None) {
                Err(refusal) => Admitted::Unknown(refusal),
                Ok(()) => return Err(Stop::PeerGone),
            },
        );
    };
    let registered = operation.command();
    if request.debug && !registered.accepts(CommonOption::Debug) {
        return Err(RequestError::DebugUnavailable.into());
    }
    let arguments = wire::check(registered, &request.arguments)
        .map_err(|refusal| RequestError::Arguments(refusal.to_string()))?;
    let queue_timeout_ms = arguments
        .integer(ArgumentName::QueueTimeoutMs)
        .map_or(0, |timeout| {
            timeout
                .as_i64()
                .and_then(|timeout| u64::try_from(timeout).ok())
                .unwrap_or(u64::MAX)
        });
    Ok(match Command::parse(operation, &arguments) {
        Ok(command) => Admitted::Ready {
            operation,
            command,
            queue_deadline: Deadline::new(broker.clock.monotonic(), queue_timeout_ms),
        },
        Err(refusal) => Admitted::NotBuilt(refusal),
    })
}

fn terminal_frame(recorded: &Recorded, debug: bool) -> Vec<u8> {
    let with_trace = recorded.debug.as_ref().filter(|_| debug).and_then(|trace| {
        let mut terminal = recorded.terminal.clone();
        terminal.debug = Some(trace.clone());
        encode_frame(&terminal.to_object()).ok()
    });
    with_trace.unwrap_or_else(|| recorded.frame.clone())
}

async fn converse(broker: &Rc<Broker>, stream: &mut UnixStream) -> Result<(), Stop> {
    let peer = stream.peer_cred().map_err(|_| Refusal::PeerNotAccepted)?;
    if peer.uid() != broker.effective_uid {
        return Err(Refusal::PeerNotAccepted.into());
    }
    let mut messages = Messages {
        decoder: FrameDecoder::default(),
        pending: VecDeque::new(),
        closing: broker.closing.subscribe(),
    };
    let hello = Hello::parse(&messages.receive(stream).await?)?;
    admit(hello.role, false)?;
    let session = session_of(&hello)?;
    let version = negotiate(&hello.protocol, &ProtocolRange::supported())?;
    let minor = version.minor.clone();
    let name = |words: String| NonEmptyText::new(words).ok_or(Stop::PeerGone);
    let welcome = Welcome::new(
        version,
        name(broker.instance.to_string())?,
        name(session.to_string())?,
        name(session.to_string())?,
    );
    send(stream, &welcome).await?;

    let request = Request::parse(&messages.receive(stream).await?)?;
    let admitted = admitted(broker, &request, &minor)?;
    let client = ClientUsage {
        skill_hash: hello
            .skill_hash
            .as_ref()
            .and_then(|hash| SkillHash::new(hash.as_str()).ok()),
        stderr_discarded: hello.stderr_discarded,
    };
    let mut progress = broker
        .submit(session, &request.request_id, admitted, client)
        .map_err(Stop::Failed)?;
    progress
        .wait_for(|progress| !progress.is_queued())
        .await
        .map_err(|_| Stop::PeerGone)?;
    send(stream, &Accepted::new(request.request_id.clone())).await?;
    let recorded = progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .ok()
        .and_then(|progress| progress.terminal().cloned())
        .ok_or(Stop::PeerGone)?;
    stream
        .write_all(&terminal_frame(&recorded, request.debug))
        .await
        .map_err(|_| Stop::PeerGone)
}

fn failure_reply(failure: &AdmissionError) -> Option<ErrorReply> {
    Some(ErrorReply::new(&Failure {
        code: wire_code(failure.code()),
        detail: NonEmptyText::new(failure.to_string())?,
    }))
}

pub async fn serve(broker: Rc<Broker>, mut stream: UnixStream) {
    let reply = match converse(&broker, &mut stream).await {
        Ok(()) | Err(Stop::PeerGone) => None,
        Err(Stop::Refused(refusal)) => Some(refusal.to_reply()),
        Err(Stop::Failed(failure)) => failure_reply(&failure),
    };
    if let Some(reply) = reply {
        let _ = send(&mut stream, &reply).await;
    }
    let _ = stream.shutdown().await;
}
