use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot, watch};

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
const GROUP_POLL_FIRST: Duration = Duration::from_millis(1);
const GROUP_POLL_MOST: Duration = Duration::from_millis(100);

pub(crate) type Exit = Result<ExitStatus, io::ErrorKind>;

pub(crate) trait Peer: Send + 'static {
    fn exited(&mut self) -> Option<Exit>;
    fn stop(&mut self) -> Exit;
    fn lingering(&self) -> bool;
    fn clean(&mut self);
}

type Shared = Arc<Mutex<dyn Peer>>;

async fn blocking<T: Send + 'static>(
    peer: &Shared,
    step: impl FnOnce(&mut dyn Peer) -> T + Send + 'static,
) -> Option<T> {
    let peer = Arc::clone(peer);
    tokio::task::spawn_blocking(move || step(&mut *lock(&peer)))
        .await
        .ok()
}

#[expect(
    clippy::disallowed_methods,
    reason = "teardown must finish on a blocking thread or in drop, where no runtime timer is available"
)]
fn pause(interval: Duration) {
    std::thread::sleep(interval);
}

struct Coordinator {
    peer: Shared,
    claimed: AtomicBool,
    done: watch::Sender<bool>,
}

impl Coordinator {
    fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    fn settle(&self) {
        let mut peer = lock(&self.peer);
        let _ = peer.stop();
        let mut waited = Duration::ZERO;
        let mut interval = GROUP_POLL_FIRST;
        loop {
            if !peer.lingering() {
                peer.clean();
                break;
            }
            if waited >= GROUP_GRACE {
                break;
            }
            pause(interval);
            waited += interval;
            interval = (interval * 2).min(GROUP_POLL_MOST);
        }
        drop(peer);
        self.done.send_replace(true);
    }
}

#[derive(Clone)]
pub(crate) struct Teardown(Arc<Coordinator>);

impl fmt::Debug for Teardown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Teardown")
            .field("done", &*self.0.done.borrow())
            .finish_non_exhaustive()
    }
}

impl Teardown {
    pub(crate) fn new<P: Peer>(peer: Arc<Mutex<P>>) -> Self {
        Self(Arc::new(Coordinator {
            peer,
            claimed: AtomicBool::new(false),
            done: watch::channel(false).0,
        }))
    }

    pub(crate) fn finish_here(&self) {
        if self.0.claim() {
            self.0.settle();
        }
    }

    pub(crate) async fn finish(&self) {
        let mut done = self.0.done.subscribe();
        let coordinator = Arc::clone(&self.0);
        drop(tokio::task::spawn_blocking(move || {
            if coordinator.claim() {
                coordinator.settle();
            }
        }));
        drop(done.wait_for(|done| *done).await);
    }

    async fn exit_within(&self, grace: Duration) -> Option<Exit> {
        tokio::time::timeout(grace, async {
            loop {
                if let Some(Some(exit)) = blocking(&self.0.peer, |peer| peer.exited()).await {
                    return exit;
                }
                tokio::time::sleep(EXIT_POLL).await;
            }
        })
        .await
        .ok()
    }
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

    pub(crate) fn try_recv(&mut self) -> Result<Option<Event>, ()> {
        match self.receiver.try_recv() {
            Ok(queued) => {
                self.backlog
                    .bytes
                    .fetch_sub(queued.bytes, Ordering::Relaxed);
                Ok(Some(queued.event))
            }
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(()),
        }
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
    shutdown: watch::Sender<bool>,
}

impl State {
    fn end(&mut self, reason: Disconnect) {
        self.ended.get_or_insert(reason);
        self.shutdown.send_replace(true);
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
            } => {
                if !self.sessions.contains_key(&session) {
                    if let Event::Target(target::Event::DetachedFromTarget(_)) = &event {
                        self.track_session(&event);
                    }
                    return Ok(());
                }
                self.track_session(&event);
                self.sessions
                    .get(&session)
                    .map_or(Ok(()), |events| events.send(event, bytes))
            }
            Incoming::Event {
                session: None,
                event,
            } => {
                self.track_session(&event);
                self.browser_events
                    .as_ref()
                    .map_or(Ok(()), |events| events.send(event, bytes))
            }
        }
    }

    fn track_session(&mut self, event: &Event) {
        if let Event::Target(target::Event::AttachedToTarget(attached)) = event {
            let (sender, receiver) = self.backlog.channel();
            self.sessions.insert(attached.session_id.clone(), sender);
            self.unclaimed.insert(attached.session_id.clone(), receiver);
        } else if let Event::Target(target::Event::DetachedFromTarget(detached)) = event {
            self.sessions.remove(&detached.session_id);
            self.unclaimed.remove(&detached.session_id);
        }
    }
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone)]
pub(crate) struct Connection {
    state: Arc<Mutex<State>>,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    teardown: Teardown,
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

#[derive(Debug)]
pub struct Pending<C: Command> {
    connection: Connection,
    id: CallId,
    reply: Option<oneshot::Receiver<Result<Value, ReplyError>>>,
    command: PhantomData<fn() -> C>,
}

impl<C: Command> Pending<C> {
    pub async fn wait(mut self) -> Result<C::Returns, Error> {
        let Some(reply) = self.reply.take() else {
            return Err(Disconnect::Closed.into());
        };
        let _forget = Forget {
            state: &self.connection.state,
            id: self.id,
        };
        let value = match reply.await {
            Ok(Ok(value)) => value,
            Ok(Err(refusal)) => {
                return Err(Error::Refused {
                    method: C::METHOD,
                    code: refusal.code,
                    message: refusal.message,
                });
            }
            Err(_) => {
                return Err(self
                    .connection
                    .ended()
                    .unwrap_or(Disconnect::Closed)
                    .into());
            }
        };
        serde_json::from_value(value).map_err(|error| Error::UnexpectedReply {
            method: C::METHOD,
            detail: error.to_string(),
        })
    }
}

impl<C: Command> Drop for Pending<C> {
    fn drop(&mut self) {
        if self.reply.is_some() {
            lock(&self.connection.state).pending.remove(&self.id);
        }
    }
}

impl Connection {
    pub(crate) fn start(
        commands: pipe::Sender,
        replies: pipe::Receiver,
        teardown: Teardown,
        backlog_limit: usize,
    ) -> (Self, Events) {
        let backlog = Backlog {
            bytes: Arc::new(AtomicUsize::new(0)),
            limit: backlog_limit,
        };
        let (browser_sender, browser_events) = backlog.channel();
        let (shutdown, ended) = watch::channel(false);
        let state = Arc::new(Mutex::new(State {
            next_id: CallId::FIRST,
            pending: HashMap::new(),
            backlog,
            sessions: HashMap::new(),
            unclaimed: HashMap::new(),
            browser_events: Some(browser_sender),
            ended: None,
            shutdown,
        }));
        let (outgoing, queued) = mpsc::unbounded_channel();
        tokio::spawn(read(replies, Arc::clone(&state), teardown.clone()));
        tokio::spawn(write(
            commands,
            queued,
            ended,
            Arc::clone(&state),
            teardown.clone(),
        ));
        (
            Self {
                state,
                outgoing,
                teardown,
            },
            browser_events,
        )
    }

    pub(crate) async fn close(&self) {
        self.end(Disconnect::Closed);
        self.teardown.finish().await;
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

    pub(crate) fn send<C: Command>(
        &self,
        session: Option<&SessionId>,
        command: &C,
    ) -> Result<Pending<C>, Error> {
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
        let message = match frame::encode(id, C::METHOD, session, command) {
            Ok(message) => message,
            Err(error) => {
                lock(&self.state).pending.remove(&id);
                return Err(Error::Unencodable {
                    method: C::METHOD,
                    detail: error.to_string(),
                });
            }
        };
        drop(self.outgoing.send(message));
        Ok(Pending {
            connection: self.clone(),
            id,
            reply: Some(reply),
            command: PhantomData,
        })
    }

    pub(crate) async fn call<C: Command>(
        &self,
        session: Option<&SessionId>,
        command: &C,
    ) -> Result<C::Returns, Error> {
        self.send(session, command)?.wait().await
    }
}

async fn read(mut replies: pipe::Receiver, state: Arc<Mutex<State>>, teardown: Teardown) {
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
        None => match teardown.exit_within(EXIT_GRACE).await {
            Some(Ok(status)) => Disconnect::Exited(status),
            Some(Err(kind)) => Disconnect::Unreaped(kind),
            None => Disconnect::PipeClosed,
        },
    };
    lock(&state).end(reason);
    teardown.finish().await;
}

async fn until_ended<T>(
    ended: &mut watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = ended.wait_for(|ended| *ended) => None,
        output = work => Some(output),
    }
}

async fn write(
    mut commands: pipe::Sender,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    mut ended: watch::Receiver<bool>,
    state: Arc<Mutex<State>>,
    teardown: Teardown,
) {
    let failure = loop {
        let Some(Some(message)) = until_ended(&mut ended, queued.recv()).await else {
            return;
        };
        match until_ended(&mut ended, commands.write_all(&message)).await {
            None => return,
            Some(Ok(())) => {}
            Some(Err(error)) => break error,
        }
    };
    lock(&state).end(Disconnect::Pipe(failure.kind()));
    teardown.finish().await;
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::unix::pipe;

    use super::{Connection, Events, Exit, Peer, Teardown, lock};
    use crate::error::{Disconnect, Error};
    use crate::event::Event;
    use crate::protocol::browser::GetVersion;
    use crate::protocol::{page, target};

    const LIMIT: usize = 1000;
    const PROMPT: Duration = Duration::from_secs(5);
    const HELD: Duration = Duration::from_secs(2);
    const EVENT: &[u8] = b"{\"method\":\"Page.loadEventFired\",\"params\":{\"timestamp\":1}}\0";
    const PAGE_EVENT: &[u8] =
        b"{\"method\":\"Page.loadEventFired\",\"sessionId\":\"S\",\"params\":{\"timestamp\":1}}\0";
    const ATTACHED: &[u8] = b"{\"method\":\"Target.attachedToTarget\",\"params\":{\"sessionId\":\"S\",\"targetInfo\":{\"targetId\":\"T\",\"type\":\"page\",\"title\":\"\",\"url\":\"\",\"attached\":true},\"waitingForDebugger\":false}}\0";

    const CHILD_ATTACHED: &[u8] = b"{\"method\":\"Target.attachedToTarget\",\"sessionId\":\"S\",\"params\":{\"sessionId\":\"C\",\"targetInfo\":{\"targetId\":\"I\",\"type\":\"iframe\",\"title\":\"\",\"url\":\"\",\"attached\":true},\"waitingForDebugger\":true}}\0";
    const CHILD_EVENT: &[u8] =
        b"{\"method\":\"Page.loadEventFired\",\"sessionId\":\"C\",\"params\":{\"timestamp\":1}}\0";
    const CHILD_DETACHED: &[u8] = b"{\"method\":\"Target.detachedFromTarget\",\"sessionId\":\"S\",\"params\":{\"sessionId\":\"C\"}}\0";

    #[derive(Debug, Default)]
    struct Fake {
        stops: usize,
        lingering: bool,
        released: bool,
    }

    impl Peer for Fake {
        fn exited(&mut self) -> Option<Exit> {
            None
        }

        fn stop(&mut self) -> Exit {
            self.stops += 1;
            Err(io::ErrorKind::Unsupported)
        }

        fn lingering(&self) -> bool {
            self.lingering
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
        commands: pipe::Receiver,
    }

    fn wire() -> Wired {
        let (commands_read, commands_write) = io::pipe().unwrap();
        let (replies_read, replies_write) = io::pipe().unwrap();
        let peer = Arc::new(Mutex::new(Fake::default()));
        let (connection, events) = Connection::start(
            pipe::Sender::from_owned_fd(OwnedFd::from(commands_write)).unwrap(),
            pipe::Receiver::from_owned_fd(OwnedFd::from(replies_read)).unwrap(),
            Teardown::new(Arc::clone(&peer)),
            LIMIT,
        );
        Wired {
            connection,
            events,
            browser: pipe::Sender::from_owned_fd(OwnedFd::from(replies_write)).unwrap(),
            peer,
            commands: pipe::Receiver::from_owned_fd(OwnedFd::from(commands_read)).unwrap(),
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

    #[tokio::test(flavor = "current_thread")]
    async fn a_target_attached_through_a_page_session_can_be_claimed_with_its_events() {
        let mut wired = wire();
        let mut before = ATTACHED.to_vec();
        before.extend(CHILD_ATTACHED);
        before.extend(CHILD_EVENT);
        answer(&mut wired, 1, &before).await;
        let page_session = serde_json::from_value(serde_json::json!("S")).unwrap();
        let mut page = wired.connection.claim(&page_session).unwrap();
        assert!(matches!(
            page.try_recv(),
            Ok(Some(Event::Target(target::Event::AttachedToTarget(_))))
        ));

        let child_session = serde_json::from_value(serde_json::json!("C")).unwrap();
        let mut child = wired.connection.claim(&child_session).unwrap();
        assert!(matches!(
            child.try_recv(),
            Ok(Some(Event::Page(page::Event::LoadEventFired(_))))
        ));

        answer(&mut wired, 2, CHILD_DETACHED).await;
        assert!(
            !lock(&wired.connection.state)
                .sessions
                .contains_key(&child_session)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_child_detached_after_its_parent_page_was_dropped_frees_its_session() {
        let mut wired = wire();
        let mut before = ATTACHED.to_vec();
        before.extend(CHILD_ATTACHED);
        answer(&mut wired, 1, &before).await;
        let page_session = serde_json::from_value(serde_json::json!("S")).unwrap();
        let child_session = serde_json::from_value(serde_json::json!("C")).unwrap();
        drop(wired.connection.claim(&page_session).unwrap());

        answer(&mut wired, 2, CHILD_DETACHED).await;
        let state = lock(&wired.connection.state);
        assert!(!state.sessions.contains_key(&child_session));
        assert!(!state.unclaimed.contains_key(&child_session));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn teardown_runs_once_and_keeps_the_profile_while_a_group_member_outlives_its_budget() {
        let peer = Arc::new(Mutex::new(Fake {
            lingering: true,
            ..Fake::default()
        }));
        let teardown = Teardown::new(Arc::clone(&peer));

        tokio::time::timeout(PROMPT, async {
            tokio::join!(teardown.finish(), teardown.finish());
        })
        .await
        .unwrap();
        teardown.finish_here();

        let fake = lock(&peer);
        assert_eq!(1, fake.stops);
        assert!(!fake.released);
    }

    #[test]
    fn the_owner_still_tears_down_when_a_cancelled_finish_never_reached_the_blocking_pool() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let peer = Arc::new(Mutex::new(Fake::default()));
        let teardown = Teardown::new(Arc::clone(&peer));
        let (release, released) = mpsc::channel::<()>();
        drop(runtime.spawn_blocking(move || released.recv_timeout(HELD)));

        let cancelled = runtime.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), teardown.finish()).await
        });
        assert!(cancelled.is_err());
        runtime.shutdown_timeout(Duration::ZERO);
        release.send(()).unwrap();
        teardown.finish_here();

        let fake = lock(&peer);
        assert_eq!(1, fake.stops);
        assert!(fake.released);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_runtime_keeps_running_while_teardown_waits_on_the_browser_process() {
        let wired = wire();
        let held = Arc::clone(&wired.peer);
        let (locked, holding) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _guard = lock(&held);
            locked.send(()).unwrap();
            released.recv_timeout(HELD).is_ok()
        });
        holding.recv().unwrap();

        drop(wired.browser);
        tokio::time::sleep(Duration::from_millis(50)).await;
        release.send(()).unwrap();

        assert!(holder.join().unwrap());
        tokio::time::timeout(PROMPT, wired.connection.close())
            .await
            .unwrap();
        assert!(lock(&wired.peer).released);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_page_kept_past_close_does_not_hold_the_command_pipe_open() {
        let mut wired = wire();
        answer(&mut wired, 1, ATTACHED).await;
        let session = serde_json::from_value(serde_json::json!("S")).unwrap();
        let page = (
            wired.connection.clone(),
            wired.connection.claim(&session).unwrap(),
        );

        tokio::time::timeout(PROMPT, wired.connection.close())
            .await
            .unwrap();

        let mut sent = Vec::new();
        tokio::time::timeout(PROMPT, wired.commands.read_to_end(&mut sent))
            .await
            .unwrap()
            .unwrap();
        assert!(lock(&wired.peer).released);
        drop(page);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn send_pipelines_commands_and_dropping_pending_removes_its_slot() {
        let mut wired = wire();
        let first = wired.connection.send(None, &GetVersion {}).unwrap();
        let second = wired.connection.send(None, &GetVersion {}).unwrap();
        let dropped = wired.connection.send(None, &GetVersion {}).unwrap();
        assert_eq!(3, lock(&wired.connection.state).pending.len());
        drop(dropped);
        assert_eq!(2, lock(&wired.connection.state).pending.len());

        let mut received = Vec::new();
        let mut chunk = [0u8; 512];
        tokio::time::timeout(PROMPT, async {
            while received.iter().filter(|&&b| b == 0).count() < 3 {
                let n = wired.commands.read(&mut chunk).await.unwrap();
                received.extend_from_slice(&chunk[..n]);
            }
        })
        .await
        .unwrap();

        let mut replies = reply(1);
        replies.extend(reply(2));
        replies.extend(reply(3));
        wired.browser.write_all(&replies).await.unwrap();

        assert_eq!("Fake/1", first.wait().await.unwrap().product);
        assert_eq!("Fake/1", second.wait().await.unwrap().product);
        assert_eq!(0, lock(&wired.connection.state).pending.len());
    }
}
