use std::collections::HashMap;
use std::io;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot};

use crate::command::Command;
use crate::error::{Disconnect, Error};
use crate::event::Event;
use crate::frame::{self, CallId, Incoming, MAX_MESSAGE_BYTES, ReplyError, Splitter};
use crate::protocol::target::{self, SessionId};

const READ_CHUNK_BYTES: usize = 64 * 1024;
pub(crate) const EVENT_BACKLOG_BYTES: usize = 64 * 1024 * 1024;
const EXIT_GRACE: Duration = Duration::from_millis(500);
const EXIT_POLL: Duration = Duration::from_millis(5);
const GROUP_GRACE: Duration = Duration::from_secs(1);

pub(crate) trait Peer: Send + 'static {
    fn exited(&mut self) -> Option<Result<ExitStatus, io::ErrorKind>>;
    fn stop(&mut self) -> Result<ExitStatus, io::ErrorKind>;
    fn lingering(&self) -> bool;
    fn clean(&mut self);
}

pub(crate) async fn tear_down<P: Peer>(peer: Arc<Mutex<P>>) {
    let stopping = Arc::clone(&peer);
    drop(tokio::task::spawn_blocking(move || lock(&stopping).stop()).await);
    drop(
        tokio::time::timeout(GROUP_GRACE, async {
            loop {
                if !lock(&peer).lingering() {
                    return;
                }
                tokio::time::sleep(EXIT_POLL).await;
            }
        })
        .await,
    );
    drop(tokio::task::spawn_blocking(move || lock(&peer).clean()).await);
}

#[derive(Debug)]
struct Queued {
    event: Event,
    bytes: usize,
}

#[derive(Debug, Clone)]
struct Backlog {
    bytes: Arc<AtomicUsize>,
    limit: usize,
}

impl Backlog {
    fn channel(&self) -> (EventSender, Events) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (
            EventSender {
                sender,
                backlog: self.clone(),
            },
            Events {
                receiver,
                backlog: self.clone(),
                claimed: None,
            },
        )
    }
}

#[derive(Debug)]
struct EventSender {
    sender: mpsc::UnboundedSender<Queued>,
    backlog: Backlog,
}

impl EventSender {
    fn send(&self, event: Event, bytes: usize) -> Result<(), Disconnect> {
        if self.sender.is_closed() {
            return Ok(());
        }
        let limit = self.backlog.limit;
        let queued = self.backlog.bytes.fetch_add(bytes, Ordering::Relaxed);
        if queued.saturating_add(bytes) > limit {
            self.backlog.bytes.fetch_sub(bytes, Ordering::Relaxed);
            return Err(Disconnect::Backlog { limit });
        }
        if self.sender.send(Queued { event, bytes }).is_err() {
            self.backlog.bytes.fetch_sub(bytes, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Events {
    receiver: mpsc::UnboundedReceiver<Queued>,
    backlog: Backlog,
    claimed: Option<Claimed>,
}

#[derive(Debug)]
struct Claimed {
    state: Weak<Mutex<State>>,
    session: SessionId,
}

impl Events {
    pub(crate) async fn recv(&mut self) -> Option<Event> {
        let queued = self.receiver.recv().await?;
        self.backlog
            .bytes
            .fetch_sub(queued.bytes, Ordering::Relaxed);
        Some(queued.event)
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        if let Some(claimed) = self.claimed.take()
            && let Some(state) = claimed.state.upgrade()
        {
            lock(&state).sessions.remove(&claimed.session);
        }
        self.receiver.close();
        while let Ok(queued) = self.receiver.try_recv() {
            self.backlog
                .bytes
                .fetch_sub(queued.bytes, Ordering::Relaxed);
        }
    }
}

#[derive(Debug)]
struct State {
    next_id: CallId,
    pending: HashMap<CallId, oneshot::Sender<Result<Value, ReplyError>>>,
    backlog: Backlog,
    sessions: HashMap<SessionId, EventSender>,
    unclaimed: HashMap<SessionId, Events>,
    browser_events: Option<EventSender>,
    ended: Option<Disconnect>,
}

impl State {
    fn end(&mut self, reason: Disconnect) {
        self.ended.get_or_insert(reason);
        self.pending.clear();
        self.sessions.clear();
        self.unclaimed.clear();
        self.browser_events = None;
    }

    fn dispatch(&mut self, incoming: Incoming, bytes: usize) -> Result<(), Disconnect> {
        match incoming {
            Incoming::Reply { id, outcome } => {
                if let Some(reply) = self.pending.remove(&id) {
                    drop(reply.send(outcome));
                }
                Ok(())
            }
            Incoming::Event {
                session: Some(session),
                event,
            } => self
                .sessions
                .get(&session)
                .map_or(Ok(()), |events| events.send(event, bytes)),
            Incoming::Event {
                session: None,
                event,
            } => {
                if let Event::Target(target::Event::AttachedToTarget(attached)) = &event {
                    let (sender, receiver) = self.backlog.channel();
                    self.sessions.insert(attached.session_id.clone(), sender);
                    self.unclaimed.insert(attached.session_id.clone(), receiver);
                } else if let Event::Target(target::Event::DetachedFromTarget(detached)) = &event {
                    self.sessions.remove(&detached.session_id);
                    self.unclaimed.remove(&detached.session_id);
                }
                self.browser_events
                    .as_ref()
                    .map_or(Ok(()), |events| events.send(event, bytes))
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone)]
pub(crate) struct Connection {
    state: Arc<Mutex<State>>,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
}

struct Forget<'a> {
    state: &'a Mutex<State>,
    id: CallId,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        lock(self.state).pending.remove(&self.id);
    }
}

impl Connection {
    pub(crate) fn start<P: Peer>(
        commands: pipe::Sender,
        replies: pipe::Receiver,
        peer: Arc<Mutex<P>>,
        backlog_limit: usize,
    ) -> (Self, Events) {
        let backlog = Backlog {
            bytes: Arc::new(AtomicUsize::new(0)),
            limit: backlog_limit,
        };
        let (browser_sender, browser_events) = backlog.channel();
        let state = Arc::new(Mutex::new(State {
            next_id: CallId::FIRST,
            pending: HashMap::new(),
            backlog,
            sessions: HashMap::new(),
            unclaimed: HashMap::new(),
            browser_events: Some(browser_sender),
            ended: None,
        }));
        let (outgoing, queued) = mpsc::unbounded_channel();
        tokio::spawn(read(replies, Arc::clone(&state), Arc::clone(&peer)));
        tokio::spawn(write(commands, queued, Arc::clone(&state), peer));
        (Self { state, outgoing }, browser_events)
    }

    pub(crate) fn ended(&self) -> Option<Disconnect> {
        lock(&self.state).ended.clone()
    }

    pub(crate) fn end(&self, reason: Disconnect) {
        lock(&self.state).end(reason);
    }

    pub(crate) fn claim(&self, session: &SessionId) -> Option<Events> {
        let mut events = lock(&self.state).unclaimed.remove(session)?;
        events.claimed = Some(Claimed {
            state: Arc::downgrade(&self.state),
            session: session.clone(),
        });
        Some(events)
    }

    pub(crate) async fn call<C: Command>(
        &self,
        session: Option<&SessionId>,
        command: &C,
    ) -> Result<C::Returns, Error> {
        let (id, reply) = {
            let mut state = lock(&self.state);
            if let Some(reason) = &state.ended {
                return Err(reason.clone().into());
            }
            let id = state.next_id;
            state.next_id = id.following();
            let (sender, reply) = oneshot::channel();
            state.pending.insert(id, sender);
            (id, reply)
        };
        let _forget = Forget {
            state: &self.state,
            id,
        };
        let message =
            frame::encode(id, C::METHOD, session, command).map_err(|error| Error::Unencodable {
                method: C::METHOD,
                detail: error.to_string(),
            })?;
        drop(self.outgoing.send(message));
        let value = match reply.await {
            Ok(Ok(value)) => value,
            Ok(Err(refusal)) => {
                return Err(Error::Refused {
                    method: C::METHOD,
                    code: refusal.code,
                    message: refusal.message,
                });
            }
            Err(_) => return Err(self.ended().unwrap_or(Disconnect::Closed).into()),
        };
        serde_json::from_value(value).map_err(|error| Error::UnexpectedReply {
            method: C::METHOD,
            detail: error.to_string(),
        })
    }
}

async fn read<P: Peer>(mut replies: pipe::Receiver, state: Arc<Mutex<State>>, peer: Arc<Mutex<P>>) {
    let mut splitter = Splitter::new(MAX_MESSAGE_BYTES);
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    let failure = loop {
        let count = match replies.read(&mut chunk).await {
            Ok(0) => break None,
            Ok(count) => count,
            Err(error) => break Some(Disconnect::Pipe(error.kind())),
        };
        let received = chunk.get(..count).unwrap_or_default();
        let handled = splitter
            .feed(received)
            .map_err(Disconnect::Malformed)
            .and_then(|messages| {
                messages.iter().try_for_each(|message| {
                    let incoming = Incoming::parse(message).map_err(Disconnect::Malformed)?;
                    lock(&state).dispatch(incoming, message.len())
                })
            });
        if let Err(reason) = handled {
            break Some(reason);
        }
    };
    let reason = match failure {
        Some(reason) => reason,
        None => tokio::time::timeout(EXIT_GRACE, async {
            loop {
                if let Some(exit) = lock(&peer).exited() {
                    return exit;
                }
                tokio::time::sleep(EXIT_POLL).await;
            }
        })
        .await
        .map_or(Disconnect::PipeClosed, |exit| match exit {
            Ok(status) => Disconnect::Exited(status),
            Err(kind) => Disconnect::Unreaped(kind),
        }),
    };
    lock(&state).end(reason);
    tear_down(peer).await;
}

async fn write<P: Peer>(
    mut commands: pipe::Sender,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    state: Arc<Mutex<State>>,
    peer: Arc<Mutex<P>>,
) {
    while let Some(message) = queued.recv().await {
        if let Err(error) = commands.write_all(&message).await {
            lock(&state).end(Disconnect::Pipe(error.kind()));
            tear_down(peer).await;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::process::ExitStatus;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::io::AsyncWriteExt as _;
    use tokio::net::unix::pipe;

    use super::{Connection, Events, Peer, lock};
    use crate::error::{Disconnect, Error};
    use crate::event::Event;
    use crate::protocol::browser::GetVersion;
    use crate::protocol::{page, target};

    const LIMIT: usize = 1000;
    const PROMPT: Duration = Duration::from_secs(5);
    const EVENT: &[u8] = b"{\"method\":\"Page.loadEventFired\",\"params\":{\"timestamp\":1}}\0";
    const PAGE_EVENT: &[u8] =
        b"{\"method\":\"Page.loadEventFired\",\"sessionId\":\"S\",\"params\":{\"timestamp\":1}}\0";
    const ATTACHED: &[u8] = b"{\"method\":\"Target.attachedToTarget\",\"params\":{\"sessionId\":\"S\",\"targetInfo\":{\"targetId\":\"T\",\"type\":\"page\",\"title\":\"\",\"url\":\"\",\"attached\":true},\"waitingForDebugger\":false}}\0";

    #[derive(Debug, Default)]
    struct Fake {
        released: bool,
    }

    impl Peer for Fake {
        fn exited(&mut self) -> Option<Result<ExitStatus, io::ErrorKind>> {
            None
        }

        fn stop(&mut self) -> Result<ExitStatus, io::ErrorKind> {
            Err(io::ErrorKind::Unsupported)
        }

        fn lingering(&self) -> bool {
            false
        }

        fn clean(&mut self) {
            self.released = true;
        }
    }

    struct Wired {
        connection: Connection,
        events: Events,
        browser: pipe::Sender,
        peer: Arc<Mutex<Fake>>,
        _commands: io::PipeReader,
    }

    fn wire() -> Wired {
        let (commands_read, commands_write) = io::pipe().unwrap();
        let (replies_read, replies_write) = io::pipe().unwrap();
        let peer = Arc::new(Mutex::new(Fake::default()));
        let (connection, events) = Connection::start(
            pipe::Sender::from_owned_fd(OwnedFd::from(commands_write)).unwrap(),
            pipe::Receiver::from_owned_fd(OwnedFd::from(replies_read)).unwrap(),
            Arc::clone(&peer),
            LIMIT,
        );
        Wired {
            connection,
            events,
            browser: pipe::Sender::from_owned_fd(OwnedFd::from(replies_write)).unwrap(),
            peer,
            _commands: commands_read,
        }
    }

    fn reply(id: u64) -> Vec<u8> {
        let mut reply = format!(
            r#"{{"id":{id},"result":{{"protocolVersion":"1.3","product":"Fake/1","revision":"","userAgent":"","jsVersion":""}}}}"#
        )
        .into_bytes();
        reply.push(0);
        reply
    }

    async fn answer(wired: &mut Wired, id: u64, before: &[u8]) {
        let mut sent = before.to_vec();
        sent.extend(reply(id));
        let (answered, written) = tokio::join!(
            wired.connection.call(None, &GetVersion {}),
            wired.browser.write_all(&sent)
        );
        written.unwrap();
        assert_eq!("Fake/1", answered.unwrap().product);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unread_events_queue_up_to_a_byte_limit_without_stalling_replies_then_disconnect() {
        let mut wired = wire();
        let fits = LIMIT / EVENT.len();

        for id in [1, 2] {
            answer(&mut wired, id, &EVENT.repeat(fits)).await;
            for _ in 0..fits {
                assert!(matches!(
                    wired.events.recv().await,
                    Some(Event::Page(page::Event::LoadEventFired(_)))
                ));
            }
        }

        let flood = EVENT.repeat(fits + 1);
        let (failed, written) = tokio::join!(
            tokio::time::timeout(PROMPT, wired.connection.call(None, &GetVersion {})),
            wired.browser.write_all(&flood)
        );
        written.unwrap();
        assert_eq!(
            Err(Error::Disconnected(Disconnect::Backlog { limit: LIMIT })),
            failed.unwrap().map(|_| ())
        );
        tokio::time::timeout(PROMPT, async {
            while !lock(&wired.peer).released {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn events_for_a_dropped_page_free_their_bytes_and_cannot_disconnect_the_browser() {
        let mut wired = wire();
        let fits = LIMIT / EVENT.len();
        let mut before = ATTACHED.to_vec();
        before.extend(PAGE_EVENT);
        answer(&mut wired, 1, &before).await;
        assert!(matches!(
            wired.events.recv().await,
            Some(Event::Target(target::Event::AttachedToTarget(_)))
        ));
        let session = serde_json::from_value(serde_json::json!("S")).unwrap();
        let page = wired.connection.claim(&session).unwrap();

        drop(page);
        let mut before = EVENT.repeat(fits);
        before.extend(PAGE_EVENT);
        answer(&mut wired, 2, &before).await;

        for _ in 0..fits {
            assert!(matches!(
                wired.events.recv().await,
                Some(Event::Page(page::Event::LoadEventFired(_)))
            ));
        }
        let backlog = lock(&wired.connection.state)
            .backlog
            .bytes
            .load(Ordering::Relaxed);
        assert_eq!(0, backlog);
    }
}
