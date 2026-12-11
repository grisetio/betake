use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;

use betake_core::{
    AdmissionError, Command, Deadline, SessionError as SessionRule, SessionId, SessionValue,
    served_operation, wire,
};
use betake_journal::SkillHash;
use betake_protocol::{
    Accepted, Admission, ClockCommand, ErrorReply, Failure, FrameDecoder, HarnessOperation, Hello,
    Message, Minor, NonEmptyText, Object, Outcome, Privileges, ProtocolRange, ProtocolVersion,
    Refusal, Request, RequestError, SessionError, TerminalResult, Welcome, admit_with,
    encode_frame, ensure_operation_available, negotiate,
};
use betake_registry::{ArgumentName, CommonOption};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::broker::{Admitted, Broker, Submitted};
use crate::credentials::CookieAsk;
use crate::failure::{RequestFailure, wire_code};
use crate::race::{First, first};
use crate::usage::ClientUsage;

const READ_BYTES: usize = 64 * 1024;

enum Stop {
    PeerGone,
    Refused(Box<Refusal>),
    Failed(AdmissionError),
    Protocol(RequestFailure),
}

impl<Error: Into<Refusal>> From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Refused(Box::new(error.into()))
    }
}

struct Peer<Stream> {
    stream: Stream,
    decoder: FrameDecoder,
    pending: VecDeque<Object>,
    closing: watch::Receiver<bool>,
}

impl<Stream: AsyncRead + AsyncWrite + Unpin> Peer<Stream> {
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
        .and_then(|name| served_operation(&name, broker.lab.installed()));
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
    let milliseconds = |name: ArgumentName| {
        arguments.integer(name).map(|timeout| {
            timeout
                .as_i64()
                .and_then(|timeout| u64::try_from(timeout).ok())
                .unwrap_or(u64::MAX)
        })
    };
    let queue_timeout_ms = milliseconds(ArgumentName::QueueTimeoutMs).unwrap_or(0);
    let execution_timeout_ms = milliseconds(ArgumentName::TimeoutMs);
    Ok(match Command::parse(operation, &arguments) {
        Ok(command) => Admitted::Ready {
            operation,
            command,
            queue_deadline: Deadline::new(broker.clock.monotonic(), queue_timeout_ms),
            execution_timeout_ms,
        },
        Err(refusal) => Admitted::NotBuilt(refusal),
    })
}

async fn converse<Stream: AsyncRead + AsyncWrite + Unpin>(
    broker: &Rc<Broker>,
    peer: &mut Peer<Stream>,
    trusted: bool,
) -> Result<(), Stop> {
    if !trusted {
        return Err(Refusal::PeerNotAccepted.into());
    }
    let hello = Hello::parse(&peer.receive().await?)?;
    let admission = admit_with(
        hello.role,
        Privileges {
            controllable_clock: broker.clock.controls().is_some(),
            harness_control: broker.harness_control,
            cookie_broker: broker.vault_settings.brokers_cookies(),
        },
    )?;
    let session = session_of(&hello)?;
    if let Admission::Clock = admission {
        return serve_clock(broker, peer, &hello, session).await;
    }
    if let Admission::Harness = admission {
        return serve_harness(broker, peer, &hello, session).await;
    }
    if let Admission::Vault = admission {
        return serve_vault(broker, peer, &hello, session).await;
    }
    broker.enter(session);
    let version = negotiate(&hello.protocol, &ProtocolRange::supported())?;
    let minor = version.minor.clone();
    peer.send(&welcome(broker, version, session)?).await?;

    let request = Request::parse(&peer.receive().await?)?;
    let _presence = broker.begin(session);
    let admitted = admitted(broker, &request, &minor)?;
    let client = ClientUsage {
        skill_hash: hello
            .skill_hash
            .as_ref()
            .and_then(|hash| SkillHash::new(hash.as_str()).ok()),
        stderr_discarded: hello.stderr_discarded,
    };
    let key = (session, request.request_id.clone());
    let attached = broker.requests.borrow().attach(&key);
    let Submitted {
        mut progress,
        written,
    } = match attached {
        Some(progress) => Submitted {
            progress,
            written: None,
        },
        None => {
            let closing = peer.closing.wait_for(|closing| *closing);
            let slot = match first(broker.request_slot(), closing).await {
                First::Left(Some(slot)) => slot,
                First::Left(None) | First::Right(_) => return Err(Stop::PeerGone),
            };
            broker
                .submit(session, &request.request_id, admitted, client, slot)
                .map_err(Stop::Failed)?
        }
    };
    progress
        .wait_for(|progress| !progress.is_queued())
        .await
        .map_err(|_| Stop::PeerGone)?;
    peer.send(&Accepted::new(request.request_id.clone()))
        .await?;
    if let Some(written) = written {
        written.confirm();
    }
    let recorded = progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .ok()
        .and_then(|progress| progress.terminal().cloned())
        .ok_or(Stop::PeerGone)?;
    let delivery = broker.deliver(session, &recorded, request.debug);
    peer.write(&delivery.frame).await?;
    if let Some(claim) = delivery.claim {
        claim.delivered();
    }
    Ok(())
}

fn welcome(broker: &Broker, version: ProtocolVersion, session: SessionId) -> Result<Welcome, Stop> {
    let name = |words: String| NonEmptyText::new(words).ok_or(Stop::PeerGone);
    Ok(Welcome::new(
        version,
        name(broker.instance.to_string())?,
        name(session.to_string())?,
        name(session.to_string())?,
    ))
}

async fn serve_clock<Stream: AsyncRead + AsyncWrite + Unpin>(
    broker: &Rc<Broker>,
    peer: &mut Peer<Stream>,
    hello: &Hello,
    session: SessionId,
) -> Result<(), Stop> {
    let Some(clock) = broker.clock.controls().cloned() else {
        return Err(Stop::PeerGone);
    };
    let version = negotiate(&hello.protocol, &ProtocolRange::supported())?;
    peer.send(&welcome(broker, version, session)?).await?;
    let request = Request::parse(&peer.receive().await?)?;
    let command = ClockCommand::parse(&request)?;
    let mut gone = [0; 1];
    let answered = first(clock.answer(command), peer.stream.read(&mut gone)).await;
    let First::Left(reading) = answered else {
        return Err(Stop::PeerGone);
    };
    let terminal = TerminalResult::new(request.request_id, Outcome::Succeeded(reading.to_result()));
    peer.send(&terminal).await
}

async fn serve_harness<Stream: AsyncRead + AsyncWrite + Unpin>(
    broker: &Rc<Broker>,
    peer: &mut Peer<Stream>,
    hello: &Hello,
    session: SessionId,
) -> Result<(), Stop> {
    let version = negotiate(&hello.protocol, &ProtocolRange::supported())?;
    peer.send(&welcome(broker, version, session)?).await?;
    let request = Request::parse(&peer.receive().await?)?;
    let operation = HarnessOperation::parse(&request)?;
    let result = broker
        .run_harness(operation, session)
        .await
        .map_err(Stop::Protocol)?;
    let terminal = TerminalResult::new(request.request_id, Outcome::Succeeded(result));
    peer.send(&terminal).await
}

async fn serve_vault<Stream: AsyncRead + AsyncWrite + Unpin>(
    broker: &Rc<Broker>,
    peer: &mut Peer<Stream>,
    hello: &Hello,
    session: SessionId,
) -> Result<(), Stop> {
    let version = negotiate(&hello.protocol, &ProtocolRange::supported())?;
    peer.send(&welcome(broker, version, session)?).await?;
    let request = Request::parse(&peer.receive().await?)?;
    let outcome = match CookieAsk::parse(&request, &broker.vault_settings) {
        Ok(ask) => match broker.read_domain_cookies(&ask).await {
            Ok(result) => Outcome::Succeeded(result),
            Err(failure) => Outcome::Failed(failure.to_wire().ok_or(Stop::PeerGone)?),
        },
        Err(refusal) => Outcome::Failed(refusal.failure().ok_or(Stop::PeerGone)?),
    };
    peer.send(&TerminalResult::new(request.request_id, outcome))
        .await
}

fn failure_reply(failure: &AdmissionError) -> Option<ErrorReply> {
    Some(ErrorReply::new(&Failure {
        code: wire_code(failure.code()),
        detail: NonEmptyText::new(failure.to_string())?,
    }))
}

fn protocol_reply(failure: &RequestFailure) -> Option<ErrorReply> {
    Some(ErrorReply::new(&failure.to_wire()?))
}

pub async fn serve(broker: Rc<Broker>, stream: UnixStream) {
    let trusted = stream
        .peer_cred()
        .is_ok_and(|credentials| credentials.uid() == broker.effective_uid);
    answer(broker, stream, trusted).await;
}

pub(crate) async fn answer<Stream: AsyncRead + AsyncWrite + Unpin>(
    broker: Rc<Broker>,
    stream: Stream,
    trusted: bool,
) {
    let mut peer = Peer {
        stream,
        decoder: FrameDecoder::default(),
        pending: VecDeque::new(),
        closing: broker.closing.subscribe(),
    };
    let reply = match converse(&broker, &mut peer, trusted).await {
        Ok(()) | Err(Stop::PeerGone) => None,
        Err(Stop::Refused(refusal)) => Some(refusal.to_reply()),
        Err(Stop::Failed(failure)) => failure_reply(&failure),
        Err(Stop::Protocol(failure)) => protocol_reply(&failure),
    };
    if let Some(reply) = reply {
        let _ = peer.send(&reply).await;
    }
    let _ = peer.stream.shutdown().await;
}

pub async fn accept(broker: &Rc<Broker>, listener: &UnixListener, stopped: impl Future) {
    let mut stopped = pin!(stopped);
    loop {
        let slot = match first(broker.connection_slot(), stopped.as_mut()).await {
            First::Left(Some(slot)) => slot,
            First::Left(None) | First::Right(_) => return,
        };
        match first(listener.accept(), stopped.as_mut()).await {
            First::Left(Ok((stream, _))) => {
                let served = serve(Rc::clone(broker), stream);
                broker.connections.spawn(async move {
                    served.await;
                    drop(slot);
                });
            }
            First::Left(Err(_)) => {}
            First::Right(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use betake_core::{Command, Deadline, SessionId, Span};
    use betake_protocol::{Object, Outcome, Status, TerminalResult};
    use betake_registry::Operation;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, duplex};
    use tokio::net::{UnixListener, UnixStream};

    use super::{accept, answer, serve};
    use crate::broker::tests::{on_broker, request_id, terminal};
    use crate::broker::{Admitted, MAX_CONNECTIONS};
    use crate::race::{First, first};
    use crate::requests::{Progress, Recorded, SESSION_FORGET};

    fn frame(json: &str) -> Vec<u8> {
        let mut frame = u32::try_from(json.len())
            .expect("short")
            .to_be_bytes()
            .to_vec();
        frame.extend_from_slice(json.as_bytes());
        frame
    }

    const HELLO: &str = r#"{"type":"hello","protocol":{"major":1,"minors":[0]},"role":"command"}"#;

    async fn greeted(path: &std::path::Path) -> UnixStream {
        let mut client = UnixStream::connect(path).await.expect("connected");
        client.write_all(&frame(HELLO)).await.expect("hello");
        client
    }

    async fn read_frame(client: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
        let mut prefix = [0; 4];
        client.read_exact(&mut prefix).await.expect("prefix");
        let mut payload = vec![0; usize::try_from(u32::from_be_bytes(prefix)).expect("length")];
        client.read_exact(&mut payload).await.expect("payload");
        payload
    }

    #[test]
    fn a_connection_past_the_limit_waits_until_another_ends() {
        on_broker("connection-limit", |broker, directory| async move {
            let path = directory.join("broker.sock");
            let listener = UnixListener::bind(&path).expect("listener");
            let clients = async {
                let mut served = Vec::new();
                for _ in 0..MAX_CONNECTIONS {
                    let mut client = greeted(&path).await;
                    read_frame(&mut client).await;
                    served.push(client);
                }
                let mut extra = greeted(&path).await;
                let soon = broker
                    .clock
                    .monotonic()
                    .saturating_add(Span::from_millis(300));
                let early = first(read_frame(&mut extra), broker.clock.sleep_until(soon)).await;
                assert!(matches!(early, First::Right(())));
                drop(served.pop());
                let patience = broker.clock.monotonic().saturating_add(Span::from_secs(5));
                let late = first(read_frame(&mut extra), broker.clock.sleep_until(patience)).await;
                assert!(matches!(late, First::Left(_)));
            };
            let served = first(
                accept(&broker, &listener, std::future::pending::<()>()),
                clients,
            )
            .await;
            assert!(matches!(served, First::Right(())));
        });
    }

    #[test]
    fn a_stop_does_not_wait_for_a_peer_that_never_reads_its_reply() {
        on_broker("unread-reply", |broker, _| async move {
            let id = request_id("unread");
            let (progress, _attached) = broker.requests.borrow_mut().open(
                (SessionId::for_session(None), id.clone()),
                broker.clock.monotonic(),
            );
            progress.send_replace(Progress::Terminal(Rc::new(Recorded {
                terminal: TerminalResult::new(id, Outcome::Succeeded(Object::new())),
                frame: vec![0; 16 * 1024 * 1024],
                debug: None,
                eligible_for_security_warning: false,
            })));
            let (mut client, server) = UnixStream::pair().expect("pair");
            broker.connections.spawn(serve(Rc::clone(&broker), server));
            client.write_all(&frame(HELLO)).await.expect("hello");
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

    #[test]
    fn a_peer_that_only_greets_does_not_keep_old_requests_past_the_forget_time() {
        on_broker("greeting-only", |broker, _| async move {
            let session = SessionId::for_session(None);
            let id = request_id("old");
            let (progress, _attached) = broker
                .requests
                .borrow_mut()
                .open((session, id.clone()), broker.clock.monotonic());
            progress.send_replace(Progress::Terminal(Rc::new(Recorded {
                terminal: TerminalResult::new(id.clone(), Outcome::Succeeded(Object::new())),
                frame: Vec::new(),
                debug: None,
                eligible_for_security_warning: false,
            })));
            let (mut client, server) = UnixStream::pair().expect("pair");
            broker.connections.spawn(serve(Rc::clone(&broker), server));
            client.write_all(&frame(HELLO)).await.expect("hello");
            read_frame(&mut client).await;
            let expired = broker.clock.monotonic().saturating_add(SESSION_FORGET);
            let (forgotten, _) = broker.requests.borrow_mut().forget_idle(expired);
            assert_eq!(vec![session], forgotten);
            assert!(broker.requests.borrow().attach(&(session, id)).is_none());
            drop(client);
        });
    }

    #[test]
    fn a_request_executes_only_after_its_accepted_frame_is_written() {
        on_broker("accepted-written", |broker, _| async move {
            let (mut client, server) = duplex(16);
            broker
                .connections
                .spawn(answer(Rc::clone(&broker), server, true));
            client.write_all(&frame(HELLO)).await.expect("hello");
            read_frame(&mut client).await;
            client
                .write_all(&frame(
                    r#"{"type":"request","request_id":"written","operation":"view.status","arguments":{}}"#,
                ))
                .await
                .expect("request");
            let key = (SessionId::for_session(None), request_id("written"));
            let soon = broker
                .clock
                .monotonic()
                .saturating_add(Span::from_millis(200));
            broker.clock.sleep_until(soon).await;
            let progress = broker.requests.borrow().attach(&key).expect("submitted");
            assert!(!progress.borrow().is_queued());
            assert_eq!(None, broker.requests.borrow().status(&key));
            let accepted = read_frame(&mut client).await;
            assert!(String::from_utf8_lossy(&accepted).contains("accepted"));
            read_frame(&mut client).await;
            assert_eq!(
                Some(Status::Succeeded),
                broker.requests.borrow().status(&key)
            );
        });
    }

    #[test]
    fn a_peer_that_stops_reading_accepted_frees_its_turn_at_the_queue_deadline() {
        on_broker("stalled-accepted", |broker, _| async move {
            let (mut client, server) = duplex(16);
            broker
                .connections
                .spawn(answer(Rc::clone(&broker), server, true));
            client.write_all(&frame(HELLO)).await.expect("hello");
            read_frame(&mut client).await;
            client
                .write_all(&frame(
                    r#"{"type":"request","request_id":"stalled","operation":"view.status","arguments":{"queue_timeout_ms":500}}"#,
                ))
                .await
                .expect("request");
            let stalled = (SessionId::DEFAULT, request_id("stalled"));
            let mut progress = loop {
                if let Some(progress) = broker.requests.borrow().attach(&stalled) {
                    break progress;
                }
                tokio::task::yield_now().await;
            };
            progress
                .wait_for(|progress| !progress.is_queued())
                .await
                .expect("holding its turn");
            let next = request_id("next");
            let next = terminal(
                &broker,
                &next,
                Admitted::Ready {
                    operation: Operation::ViewStatus,
                    command: Command::ViewStatus,
                    queue_deadline: Deadline::new(broker.clock.monotonic(), 60_000),
                    execution_timeout_ms: None,
                },
            );
            let patience = broker.clock.monotonic().saturating_add(Span::from_secs(5));
            let First::Left(recorded) = first(next, broker.clock.sleep_until(patience)).await
            else {
                panic!("the next request in the session ran");
            };
            assert_eq!(Status::Succeeded, recorded.terminal.outcome.status());
            assert_eq!(
                Some(Status::Failed),
                broker.requests.borrow().status(&stalled)
            );
            drop(client);
        });
    }
}
