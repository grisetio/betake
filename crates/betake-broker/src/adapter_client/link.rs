use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use betake_adapter_protocol::types::EngineInfo;
use betake_adapter_protocol::{
    BrokerSession, Call, Completion, DeadlineMs, Encoded, Event, FromAdapter, MonotonicMs,
    Operation, RequestId, SendError, StreamId, Ticket, Welcome, ops,
};
use betake_core::{Capability, CapabilitySet, Deadline, Monotonic, MonotonicSource};
use tokio::sync::Notify;

use super::error::{BrokeProtocol, EngineError, LinkEnd, report_broken_protocol};
use super::mirrors::Mirrors;

const MAX_WAITING_REQUESTS: usize = 256;
const MAX_QUEUED_BYTES: usize = 16 << 20;

pub trait EngineEvents {
    fn event(&mut self, event: Event);
    fn stream_lost(&mut self, stream: StreamId);
}

enum Slot {
    Awaited(Option<Waker>),
    Abandoned,
    Settled(Result<Completion, EngineError>),
}

struct State {
    session: BrokerSession,
    slots: BTreeMap<RequestId, Slot>,
    end: Option<LinkEnd>,
    lost_streams: Vec<StreamId>,
    kill: bool,
    written_since_sync: bool,
}

pub(super) struct Shared {
    state: RefCell<State>,
    mirrors: RefCell<Mirrors>,
    events: RefCell<Box<dyn EngineEvents>>,
    clock: Rc<dyn MonotonicSource>,
    engine: EngineInfo,
    capabilities: CapabilitySet,
    outbox: Notify,
    sent: Notify,
    control: Notify,
}

impl Shared {
    pub(super) fn new(
        session: BrokerSession,
        welcome: Welcome,
        clock: Rc<dyn MonotonicSource>,
        events: Box<dyn EngineEvents>,
    ) -> Self {
        Self {
            state: RefCell::new(State {
                session,
                slots: BTreeMap::new(),
                end: None,
                lost_streams: Vec::new(),
                kill: false,
                written_since_sync: false,
            }),
            mirrors: RefCell::new(Mirrors::default()),
            events: RefCell::new(events),
            clock,
            capabilities: welcome
                .capabilities
                .iter()
                .filter_map(|capability| Capability::parse(capability.as_str()))
                .collect(),
            engine: welcome.engine,
            outbox: Notify::new(),
            sent: Notify::new(),
            control: Notify::new(),
        }
    }

    pub(super) fn apply_received(&self) -> Result<(), LinkEnd> {
        let mut applied = false;
        loop {
            let polled = {
                let mut state = self.state.borrow_mut();
                if let Some(end) = state.end {
                    return Err(end);
                }
                state.session.poll_message()
            };
            applied |= matches!(polled, Ok(Some(_)));
            match polled {
                Ok(None) => {
                    if applied {
                        self.outbox.notify_one();
                    }
                    return Ok(());
                }
                Ok(Some(FromAdapter::Event(event))) => {
                    self.mirrors.borrow_mut().apply(&event, self.clock.now());
                    self.events.borrow_mut().event(event);
                }
                Ok(Some(FromAdapter::Completed(completion))) => self.settle(completion),
                Ok(Some(FromAdapter::Violation(notice))) => {
                    report_broken_protocol(&format!("{}: {}", notice.reason, notice.detail));
                    return Err(LinkEnd::BrokeProtocol);
                }
                Ok(Some(FromAdapter::Welcomed(_) | FromAdapter::Refused(_))) => {
                    report_broken_protocol("the adapter repeated its handshake");
                    return Err(LinkEnd::BrokeProtocol);
                }
                Err(violation) => {
                    report_broken_protocol(&format!("{}: {violation}", violation.reason()));
                    return Err(LinkEnd::BrokeProtocol);
                }
            }
        }
    }

    pub(super) fn expire_cleanups(&self) -> Result<Option<Duration>, LinkEnd> {
        let now = milliseconds(self.clock.now());
        let mut state = self.state.borrow_mut();
        if let Some(end) = state.end {
            return Err(end);
        }
        if let Err(violation) = state.session.expire_due(now) {
            report_broken_protocol(&format!("{}: {violation}", violation.reason()));
            return Err(LinkEnd::BrokeProtocol);
        }
        Ok(state.session.poll_deadline(now).map(|due| {
            Duration::from_millis(u64::try_from(due.0.saturating_sub(now.0)).unwrap_or(0))
        }))
    }

    pub(super) fn wrote(&self) {
        self.state.borrow_mut().session.transmitted();
        self.sent.notify_one();
    }

    pub(super) async fn armed(&self) {
        self.sent.notified().await;
    }

    pub(super) fn extend(&self, data: &[u8]) {
        self.state.borrow_mut().session.extend(data);
    }

    pub(super) fn next_to_write(&self) -> Option<Encoded> {
        self.state.borrow_mut().session.poll_transmit()
    }

    pub(super) async fn written(&self) {
        self.outbox.notified().await;
    }

    pub(super) async fn asked(&self) {
        self.control.notified().await;
    }

    pub(super) fn ended(&self) -> Option<LinkEnd> {
        self.state.borrow().end
    }

    pub(super) fn kill_asked(&self) -> bool {
        self.state.borrow().kill
    }

    pub(super) fn end(&self, end: LinkEnd) {
        let wakers = {
            let mut state = self.state.borrow_mut();
            if state.end.is_some() {
                return;
            }
            state.end = Some(end);
            state.lost_streams = state.session.connection_lost().streams;
            while state.session.poll_transmit().is_some() {}
            let mut wakers = Vec::new();
            state.slots = std::mem::take(&mut state.slots)
                .into_iter()
                .filter_map(|(id, slot)| match slot {
                    Slot::Awaited(waker) => {
                        wakers.extend(waker);
                        Some((id, Slot::Settled(Err(end.error()))))
                    }
                    Slot::Abandoned => None,
                    settled @ Slot::Settled(_) => Some((id, settled)),
                })
                .collect();
            wakers
        };
        wakers.into_iter().for_each(Waker::wake);
        self.control.notify_one();
    }

    pub(super) fn report_lost_streams(&self) {
        let streams = std::mem::take(&mut self.state.borrow_mut().lost_streams);
        for stream in streams {
            self.events.borrow_mut().stream_lost(stream);
        }
    }

    fn settle(&self, completion: Completion) {
        let waker = {
            let mut state = self.state.borrow_mut();
            let id = completion.id();
            match state.slots.remove(&id) {
                Some(Slot::Awaited(waker)) => {
                    state.slots.insert(id, Slot::Settled(Ok(completion)));
                    waker
                }
                Some(settled @ Slot::Settled(_)) => {
                    state.slots.insert(id, settled);
                    None
                }
                Some(Slot::Abandoned) | None => {
                    let _ = state.session.discard(completion);
                    None
                }
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn abandon<C: Call>(&self, ticket: &Ticket<C>, cancel: bool) {
        let id = ticket.id();
        let queued = {
            let mut state = self.state.borrow_mut();
            match state.slots.remove(&id) {
                Some(Slot::Awaited(_)) => {
                    state.slots.insert(id, Slot::Abandoned);
                    let cancelled = cancel && matches!(state.session.cancel(ticket), Ok(true));
                    state.written_since_sync |= cancelled;
                    cancelled
                }
                Some(Slot::Settled(Ok(completion))) => {
                    matches!(state.session.discard(completion), Ok(true))
                }
                Some(Slot::Settled(Err(_)) | Slot::Abandoned) | None => false,
            }
        };
        if queued {
            self.outbox.notify_one();
        }
    }
}

fn milliseconds(now: Monotonic) -> MonotonicMs {
    MonotonicMs(i64::try_from(now.as_micros() / 1_000).unwrap_or(i64::MAX))
}

#[derive(Clone)]
pub struct EngineLink {
    shared: Rc<Shared>,
}

impl EngineLink {
    pub(super) fn new(shared: Rc<Shared>) -> Self {
        Self { shared }
    }

    pub fn send<C: Call>(&self, call: C, deadline: &Deadline) -> Result<InFlight<C>, EngineError> {
        self.request(call, Some(deadline))
    }

    pub fn request<C: Call>(
        &self,
        call: C,
        deadline: Option<&Deadline>,
    ) -> Result<InFlight<C>, EngineError> {
        let deadline = deadline.map(|deadline| {
            let remaining = deadline.remaining_ms(self.shared.clock.now());
            DeadlineMs::new(i64::try_from(remaining).unwrap_or(i64::MAX)).unwrap_or(DeadlineMs::MIN)
        });
        let ticket = {
            let mut state = self.shared.state.borrow_mut();
            if let Some(end) = state.end {
                return Err(end.error());
            }
            if let Some(capabilities) = state.session.capabilities()
                && !capabilities.any_of(C::OPERATION.capabilities())
            {
                return Err(EngineError::Unsupported(C::OPERATION));
            }
            if state.slots.len() >= MAX_WAITING_REQUESTS {
                return Err(EngineError::Backpressure);
            }
            let queue_limit = if C::OPERATION == Operation::Upload {
                MAX_QUEUED_BYTES + betake_protocol::MAX_FILE_BYTES
            } else {
                MAX_QUEUED_BYTES
            };
            let ticket = state
                .session
                .send_within(call, deadline, queue_limit)
                .map_err(|error| match error {
                    SendError::Unsupported(operation) => EngineError::Unsupported(operation),
                    SendError::NotReady | SendError::Closed => EngineError::Lost,
                    SendError::QueueFull { .. } => EngineError::Backpressure,
                    unsendable @ (SendError::RequestIdsExhausted
                    | SendError::EventNotDeclared(_)
                    | SendError::StreamNotOpen(_)
                    | SendError::NotPending(_)
                    | SendError::ForeignSession(_)
                    | SendError::CancelledStreamOpen(_)
                    | SendError::Encode(_)) => EngineError::Unsendable(unsendable),
                })?;
            state.slots.insert(ticket.id(), Slot::Awaited(None));
            state.written_since_sync |= C::OPERATION != Operation::Sync;
            ticket
        };
        self.shared.outbox.notify_one();
        Ok(InFlight {
            shared: Rc::clone(&self.shared),
            ticket,
            settled: false,
        })
    }

    pub fn capabilities(&self) -> CapabilitySet {
        self.shared.capabilities
    }

    pub fn engine(&self) -> &EngineInfo {
        &self.shared.engine
    }

    pub fn with_mirrors<R>(&self, read: impl FnOnce(&mut Mirrors) -> R) -> R {
        read(&mut self.shared.mirrors.borrow_mut())
    }

    pub fn unanswered(&self) -> usize {
        self.shared
            .state
            .borrow()
            .slots
            .values()
            .filter(|slot| match slot {
                Slot::Awaited(_) | Slot::Abandoned => true,
                Slot::Settled(_) => false,
            })
            .count()
    }

    pub fn ended(&self) -> Option<LinkEnd> {
        self.shared.ended()
    }

    pub fn synced(&self) -> bool {
        let state = self.shared.state.borrow();
        state.end.is_some() || !state.written_since_sync
    }

    pub async fn sync(&self) {
        if self.synced() {
            return;
        }
        self.shared.state.borrow_mut().written_since_sync = false;
        if let Ok(synced) = self.request(ops::Sync {}, None) {
            let _ = synced.await;
        }
    }

    pub fn close(&self) {
        self.shared.end(LinkEnd::Closed);
    }

    pub fn kill(&self) {
        self.shared.state.borrow_mut().kill = true;
        self.shared.end(LinkEnd::Closed);
        self.shared.control.notify_one();
    }
}

#[must_use = "dropping a request in flight cancels it"]
pub struct InFlight<C: Call> {
    shared: Rc<Shared>,
    ticket: Ticket<C>,
    settled: bool,
}

impl<C: Call> InFlight<C> {
    pub fn id(&self) -> RequestId {
        self.ticket.id()
    }

    pub fn detach(mut self) {
        self.settled = true;
        self.shared.abandon(&self.ticket, false);
    }
}

impl<C: Call> Future for InFlight<C> {
    type Output = Result<C::Output, EngineError>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let id = this.ticket.id();
        let settled = {
            let mut state = this.shared.state.borrow_mut();
            match state.slots.remove(&id) {
                Some(Slot::Awaited(_)) => {
                    state
                        .slots
                        .insert(id, Slot::Awaited(Some(context.waker().clone())));
                    return Poll::Pending;
                }
                Some(Slot::Settled(result)) => result,
                Some(Slot::Abandoned) | None => Err(EngineError::Lost),
            }
        };
        this.settled = true;
        Poll::Ready(settled.and_then(|completion| {
            this.ticket
                .claim(completion)
                .map_err(|_| EngineError::Violation(BrokeProtocol))?
                .map_err(EngineError::Adapter)
        }))
    }
}

impl<C: Call> Drop for InFlight<C> {
    fn drop(&mut self) {
        if !self.settled {
            self.shared.abandon(&self.ticket, true);
        }
    }
}
