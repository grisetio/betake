use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use betake_pipe::{
    Backlog, CallId, EventReceiver, EventSender, Handler, PipeTransport, ReplyError, Teardown, lock,
};
use serde_json::Value;
use tokio::net::unix::pipe;
use tokio::sync::oneshot;

pub(crate) use betake_pipe::EVENT_BACKLOG_BYTES;

use crate::command::Command;
use crate::error::{Disconnect, Error};
use crate::event::Event;
use crate::frame::{self, Incoming};
use crate::protocol::target::{self, SessionId};

pub(crate) type Events = EventReceiver<Event>;

#[derive(Debug)]
struct State {
    next_id: CallId,
    pending: HashMap<CallId, oneshot::Sender<Result<Value, ReplyError>>>,
    backlog: Backlog,
    sessions: HashMap<SessionId, EventSender<Event>>,
    unclaimed: HashMap<SessionId, Events>,
    browser_events: Option<EventSender<Event>>,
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

struct Dispatch(Arc<Mutex<State>>);

impl Handler for Dispatch {
    fn on_message(&self, message: &[u8]) -> Result<(), Disconnect> {
        let incoming = Incoming::parse(message).map_err(Disconnect::Malformed)?;
        lock(&self.0).dispatch(incoming, message.len())
    }

    fn on_disconnect(&self, reason: Disconnect) {
        lock(&self.0).end(reason);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Connection {
    state: Arc<Mutex<State>>,
    transport: PipeTransport,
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
                return Err(self.connection.ended().unwrap_or(Disconnect::Closed).into());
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
        let backlog = Backlog::new(backlog_limit);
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
        let handler = Arc::new(Dispatch(Arc::clone(&state)));
        let transport = PipeTransport::start(commands, replies, teardown, handler);
        (Self { state, transport }, browser_events)
    }

    pub(crate) async fn close(&self) {
        self.end(Disconnect::Closed);
        self.transport.finish().await;
    }

    pub(crate) fn ended(&self) -> Option<Disconnect> {
        lock(&self.state).ended.clone()
    }

    pub(crate) fn end(&self, reason: Disconnect) {
        lock(&self.state).end(reason);
        self.transport.stop_writing();
    }

    pub(crate) fn claim(&self, session: &SessionId) -> Option<Events> {
        let mut events = lock(&self.state).unclaimed.remove(session)?;
        let state = Arc::downgrade(&self.state);
        let session = session.clone();
        events.set_on_drop(move || {
            if let Some(state) = state.upgrade() {
                lock(&state).sessions.remove(&session);
            }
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
        self.transport.send(message);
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

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use betake_pipe::{Exit, Peer, Teardown, lock};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::unix::pipe;

    use super::{Connection, Events};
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
        let backlog = lock(&wired.connection.state).backlog.queued_bytes();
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
