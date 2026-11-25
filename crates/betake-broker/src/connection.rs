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

struct Peer {
    stream: UnixStream,
    decoder: FrameDecoder,
    pending: VecDeque<Object>,
    closing: watch::Receiver<bool>,
}

impl Peer {
    async fn receive(&mut self) -> Result<Object, Stop> {
        let mut buffer = vec![0; READ_BYTES];
        loop {
            if let Some(message) = self.pending.pop_front() {
                return Ok(message);
            }
            let closing = self.closing.wait_for(|closing| *closing);
            let read = match first(self.stream.read(&mut buffer), closing).await {
                First::Left(Ok(read)) if read > 0 => read,
                First::Left(Ok(_) | Err(_)) | First::Right(_) => return Err(Stop::PeerGone),
            };
            let received = buffer.get(..read).unwrap_or_default();
            self.pending.extend(self.decoder.feed(received)?);
        }
    }

    async fn write(&mut self, frame: &[u8]) -> Result<(), Stop> {
        let closing = self.closing.wait_for(|closing| *closing);
        match first(self.stream.write_all(frame), closing).await {
            First::Left(Ok(())) => Ok(()),
            First::Left(Err(_)) | First::Right(_) => Err(Stop::PeerGone),
        }
    }

    async fn send(&mut self, message: &impl Message) -> Result<(), Stop> {
        let frame = encode_frame(&message.to_object()).map_err(|_| Stop::PeerGone)?;
        self.write(&frame).await
    }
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
        .map_err(|refusal| RequestError::Arguments(refusal.detail()))?;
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

async fn converse(broker: &Rc<Broker>, peer: &mut Peer) -> Result<(), Stop> {
    let credentials = peer
        .stream
        .peer_cred()
        .map_err(|_| Refusal::PeerNotAccepted)?;
    if credentials.uid() != broker.effective_uid {
        return Err(Refusal::PeerNotAccepted.into());
    }
    let hello = Hello::parse(&peer.receive().await?)?;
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
    peer.send(&welcome).await?;

    let request = Request::parse(&peer.receive().await?)?;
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
    peer.send(&Accepted::new(request.request_id.clone()))
        .await?;
    let recorded = progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .ok()
        .and_then(|progress| progress.terminal().cloned())
        .ok_or(Stop::PeerGone)?;
    peer.write(&terminal_frame(&recorded, request.debug)).await
}

fn failure_reply(failure: &AdmissionError) -> Option<ErrorReply> {
    Some(ErrorReply::new(&Failure {
        code: wire_code(failure.code()),
        detail: NonEmptyText::new(failure.to_string())?,
    }))
}

pub async fn serve(broker: Rc<Broker>, stream: UnixStream) {
    let mut peer = Peer {
        stream,
        decoder: FrameDecoder::default(),
        pending: VecDeque::new(),
        closing: broker.closing.subscribe(),
    };
    let reply = match converse(&broker, &mut peer).await {
        Ok(()) | Err(Stop::PeerGone) => None,
        Err(Stop::Refused(refusal)) => Some(refusal.to_reply()),
        Err(Stop::Failed(failure)) => failure_reply(&failure),
    };
    if let Some(reply) = reply {
        let _ = peer.send(&reply).await;
    }
    let _ = peer.stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use betake_core::{SessionId, Span};
    use betake_protocol::{Object, Outcome, TerminalResult};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    use super::serve;
    use crate::broker::tests::{on_broker, request_id};
    use crate::race::{First, first};
    use crate::requests::{Progress, Recorded};

    fn frame(json: &str) -> Vec<u8> {
        let mut frame = u32::try_from(json.len())
            .expect("short")
            .to_be_bytes()
            .to_vec();
        frame.extend_from_slice(json.as_bytes());
        frame
    }

    #[test]
    fn a_stop_does_not_wait_for_a_peer_that_never_reads_its_reply() {
        on_broker("unread-reply", |broker, _| async move {
            let id = request_id("unread");
            let (progress, _attached) = broker
                .requests
                .borrow_mut()
                .open((SessionId::for_session(None), id.clone()));
            progress.send_replace(Progress::Terminal(Rc::new(Recorded {
                terminal: TerminalResult::new(id, Outcome::Succeeded(Object::new())),
                frame: vec![0; 16 * 1024 * 1024],
                debug: None,
            })));
            let (mut client, server) = UnixStream::pair().expect("pair");
            broker.connections.spawn(serve(Rc::clone(&broker), server));
            client
                .write_all(&frame(
                    r#"{"type":"hello","protocol":{"major":1,"minors":[0]},"role":"command"}"#,
                ))
                .await
                .expect("hello");
            client
                .write_all(&frame(
                    r#"{"type":"request","request_id":"unread","operation":"view.status","arguments":{}}"#,
                ))
                .await
                .expect("request");
            let mut received = 0;
            let mut buffer = vec![0; 64 * 1024];
            while received < 64 * 1024 {
                received += client.read(&mut buffer).await.expect("reply");
            }
            let patience = broker.clock.monotonic().saturating_add(Span::from_secs(5));
            let stopped = first(broker.stop(), broker.clock.sleep_until(patience)).await;
            assert_eq!(First::Left(()), stopped);
            drop(client);
        });
    }
}
