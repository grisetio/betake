use std::collections::HashMap;
use std::io;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot};

use crate::command::Command;
use crate::error::{Disconnect, Error, Malformed};
use crate::event::Event;
use crate::frame::{self, CallId, Incoming, MAX_MESSAGE_BYTES, ReplyError, Splitter};
use crate::protocol::target::{self, SessionId};

const READ_CHUNK_BYTES: usize = 64 * 1024;
const EXIT_GRACE: Duration = Duration::from_millis(500);
const EXIT_POLL: Duration = Duration::from_millis(5);

pub(crate) trait Peer: Send + 'static {
    fn exited(&mut self) -> Option<Result<ExitStatus, io::ErrorKind>>;
    fn release(&mut self) -> Result<ExitStatus, io::ErrorKind>;
}

pub(crate) type Events = mpsc::UnboundedReceiver<Event>;

#[derive(Debug)]
struct State {
    next_id: CallId,
    pending: HashMap<CallId, oneshot::Sender<Result<Value, ReplyError>>>,
    sessions: HashMap<SessionId, mpsc::UnboundedSender<Event>>,
    unclaimed: HashMap<SessionId, Events>,
    browser_events: Option<mpsc::UnboundedSender<Event>>,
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

    fn dispatch(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Reply { id, outcome } => {
                if let Some(reply) = self.pending.remove(&id) {
                    drop(reply.send(outcome));
                }
            }
            Incoming::Event {
                session: Some(session),
                event,
            } => {
                if let Some(events) = self.sessions.get(&session) {
                    drop(events.send(event));
                }
            }
            Incoming::Event {
                session: None,
                event,
            } => {
                if let Event::Target(target::Event::AttachedToTarget(attached)) = &event {
                    let (sender, receiver) = mpsc::unbounded_channel();
                    self.sessions.insert(attached.session_id.clone(), sender);
                    self.unclaimed.insert(attached.session_id.clone(), receiver);
                } else if let Event::Target(target::Event::DetachedFromTarget(detached)) = &event {
                    self.sessions.remove(&detached.session_id);
                    self.unclaimed.remove(&detached.session_id);
                }
                if let Some(events) = &self.browser_events {
                    drop(events.send(event));
                }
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
    ) -> (Self, Events) {
        let (browser_sender, browser_events) = mpsc::unbounded_channel();
        let state = Arc::new(Mutex::new(State {
            next_id: CallId::FIRST,
            pending: HashMap::new(),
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
        lock(&self.state).unclaimed.remove(session)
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
        let handled = splitter.feed(received).and_then(|messages| {
            messages.iter().try_for_each(|message| {
                let incoming = Incoming::parse(message)?;
                lock(&state).dispatch(incoming);
                Ok::<(), Malformed>(())
            })
        });
        if let Err(malformed) = handled {
            break Some(Disconnect::Malformed(malformed));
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
    let _ = lock(&peer).release();
    lock(&state).end(reason);
}

async fn write<P: Peer>(
    mut commands: pipe::Sender,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    state: Arc<Mutex<State>>,
    peer: Arc<Mutex<P>>,
) {
    while let Some(message) = queued.recv().await {
        if let Err(error) = commands.write_all(&message).await {
            let _ = lock(&peer).release();
            lock(&state).end(Disconnect::Pipe(error.kind()));
            return;
        }
    }
}
