use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::vec::Vec;
use core::marker::PhantomData;

use bytes::BytesMut;

use crate::error::{EncodeError, SendError, Violation, invalid};
use crate::events::Event;
use crate::framing::{Encoded, FrameReader};
use crate::ids::{DeadlineMs, HoldId, RequestId, SessionKey, StreamId, TabId};
use crate::message::{
    AdapterMessage, BrokerMessage, Cancel, Hello, MAJOR, Refused, Reply, Request, ViolationNotice,
    Welcome, decode_from_adapter,
};
use crate::ops::{self, AnyOutcome, Call, Operation, Outcome, SessionEffect};
use crate::types::{AdapterError, Capabilities, EngineInfo};

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    id: RequestId,
    session: SessionKey,
    outcome: Box<AnyOutcome>,
}

impl Completion {
    pub fn id(&self) -> RequestId {
        self.id
    }

    pub fn operation(&self) -> Operation {
        self.outcome.operation()
    }

    pub fn into_outcome(self) -> AnyOutcome {
        *self.outcome
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ticket<C> {
    id: RequestId,
    session: SessionKey,
    call: PhantomData<fn() -> C>,
}

impl<C: Call> Ticket<C> {
    pub fn id(&self) -> RequestId {
        self.id
    }

    pub fn claim(&self, completion: Completion) -> Result<Outcome<C::Output>, Completion> {
        if completion.id != self.id || completion.session != self.session {
            return Err(completion);
        }
        C::claim(completion.outcome).map_err(|outcome| Completion {
            id: completion.id,
            session: completion.session,
            outcome,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonotonicMs(pub i64);

impl MonotonicMs {
    fn after(self, deadline: DeadlineMs) -> Self {
        Self(self.0.saturating_add(deadline.get()))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FromAdapter {
    Welcomed(Welcome),
    Refused(Refused),
    Event(Event),
    Completed(Completion),
    Violation(ViolationNotice),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lost {
    pub requests: Vec<(RequestId, Operation)>,
    pub streams: Vec<StreamId>,
    pub holds: Vec<HoldId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timer {
    Queued(DeadlineMs),
    Unarmed(DeadlineMs),
    Due(MonotonicMs),
}

impl Timer {
    fn arm(&mut self, now: MonotonicMs) -> Option<MonotonicMs> {
        match *self {
            Self::Queued(_) => None,
            Self::Unarmed(deadline) => {
                let due = now.after(deadline);
                *self = Self::Due(due);
                Some(due)
            }
            Self::Due(due) => Some(due),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Caller,
    Session(Timer),
}

#[derive(Debug)]
struct Pending {
    operation: Operation,
    effect: SessionEffect,
    deadline: Option<DeadlineMs>,
    origin: Origin,
    cancelled: bool,
}

#[derive(Debug)]
enum State {
    AwaitingWelcome,
    Ready {
        capabilities: Capabilities,
        engine: EngineInfo,
        minor: i64,
    },
    Closed(Option<Violation>),
}

#[derive(Debug)]
pub struct BrokerSession {
    key: SessionKey,
    reader: FrameReader,
    outbox: VecDeque<(Option<RequestId>, Encoded)>,
    transmitting: Vec<RequestId>,
    offered: Vec<i64>,
    state: State,
    last_id: Option<RequestId>,
    pending: BTreeMap<RequestId, Pending>,
    streams: BTreeMap<StreamId, (TabId, Option<DeadlineMs>)>,
    closing: BTreeSet<StreamId>,
    holds: BTreeMap<HoldId, TabId>,
}

impl BrokerSession {
    pub fn new(minors: Vec<i64>) -> Result<Self, SendError> {
        let hello = BrokerMessage::Hello(Hello::new(minors.clone())).encode()?;
        Ok(Self {
            key: SessionKey::fresh(),
            reader: FrameReader::default(),
            outbox: VecDeque::from([(None, hello)]),
            transmitting: Vec::new(),
            offered: minors,
            state: State::AwaitingWelcome,
            last_id: None,
            pending: BTreeMap::new(),
            streams: BTreeMap::new(),
            closing: BTreeSet::new(),
            holds: BTreeMap::new(),
        })
    }

    pub fn buffer_mut(&mut self) -> &mut BytesMut {
        self.reader.buffer_mut()
    }

    pub fn extend(&mut self, data: &[u8]) {
        self.reader.extend(data);
    }

    pub fn poll_transmit(&mut self) -> Option<Encoded> {
        let (cleanup, frame) = self.outbox.pop_front()?;
        self.transmitting.extend(cleanup);
        Some(frame)
    }

    pub fn transmitted(&mut self) {
        for id in core::mem::take(&mut self.transmitting) {
            if let Some(pending) = self.pending.get_mut(&id)
                && let Origin::Session(Timer::Queued(deadline)) = pending.origin
            {
                pending.origin = Origin::Session(Timer::Unarmed(deadline));
            }
        }
    }

    pub fn capabilities(&self) -> Option<Capabilities> {
        match &self.state {
            State::Ready { capabilities, .. } => Some(*capabilities),
            State::AwaitingWelcome | State::Closed(_) => None,
        }
    }

    pub fn engine(&self) -> Option<(&EngineInfo, i64)> {
        match &self.state {
            State::Ready { engine, minor, .. } => Some((engine, *minor)),
            State::AwaitingWelcome | State::Closed(_) => None,
        }
    }

    pub fn is_stream_open(&self, stream: StreamId) -> bool {
        self.streams.contains_key(&stream)
    }

    pub fn is_holding(&self, tab: &TabId) -> bool {
        self.holds.values().any(|held| held == tab)
    }

    pub fn pending_requests(&self) -> usize {
        self.pending.len()
    }

    pub fn queued_bytes(&self) -> usize {
        self.outbox.iter().map(|(_, frame)| frame.len()).sum()
    }

    pub fn send<C: Call>(
        &mut self,
        call: C,
        deadline: Option<DeadlineMs>,
    ) -> Result<Ticket<C>, SendError> {
        self.send_within(call, deadline, usize::MAX)
    }

    pub fn send_within<C: Call>(
        &mut self,
        call: C,
        deadline: Option<DeadlineMs>,
        queue_limit: usize,
    ) -> Result<Ticket<C>, SendError> {
        let capabilities = match &self.state {
            State::Ready { capabilities, .. } => *capabilities,
            State::AwaitingWelcome => return Err(SendError::NotReady),
            State::Closed(_) => return Err(SendError::Closed),
        };
        if !capabilities.any_of(C::OPERATION.capabilities()) {
            return Err(SendError::Unsupported(C::OPERATION));
        }
        let id = self.issue(call, deadline, Origin::Caller, queue_limit)?;
        Ok(Ticket {
            id,
            session: self.key,
            call: PhantomData,
        })
    }

    fn issue<C: Call>(
        &mut self,
        call: C,
        deadline: Option<DeadlineMs>,
        origin: Origin,
        queue_limit: usize,
    ) -> Result<RequestId, SendError> {
        let id = match self.last_id {
            None => RequestId::MIN,
            Some(last) => last.next().ok_or(SendError::RequestIdsExhausted)?,
        };
        let queued = self.queued_bytes();
        let full = SendError::QueueFull {
            queued,
            limit: queue_limit,
        };
        if queued >= queue_limit {
            return Err(full);
        }
        let effect = call.effect();
        let encoded = Request {
            id,
            deadline,
            call: call.into_any(),
        }
        .encode()?;
        if encoded.len() > queue_limit {
            return Err(EncodeError::MessageTooLarge {
                bytes: encoded.len(),
                limit: queue_limit,
            }
            .into());
        }
        if queued.saturating_add(encoded.len()) > queue_limit {
            return Err(full);
        }
        let cleanup = matches!(origin, Origin::Session(_)).then_some(id);
        self.outbox.push_back((cleanup, encoded));
        self.last_id = Some(id);
        match &effect {
            SessionEffect::OpensHold(tab) => {
                self.holds.insert(HoldId::from(id), tab.clone());
            }
            SessionEffect::ReleasesHold(hold) => {
                self.holds.remove(hold);
            }
            SessionEffect::None
            | SessionEffect::OpensStream(_)
            | SessionEffect::ClosesStream(_) => {}
        }
        self.pending.insert(
            id,
            Pending {
                operation: C::OPERATION,
                effect,
                deadline,
                origin,
                cancelled: false,
            },
        );
        Ok(id)
    }

    pub fn cancel<C: Call>(&mut self, ticket: &Ticket<C>) -> Result<bool, SendError> {
        let id = ticket.id;
        if ticket.session != self.key {
            return Err(SendError::ForeignSession(id));
        }
        let Some(pending) = self
            .pending
            .get_mut(&id)
            .filter(|pending| pending.origin == Origin::Caller && !pending.cancelled)
        else {
            return Ok(false);
        };
        let encoded = BrokerMessage::Cancel(Cancel { request_id: id }).encode()?;
        pending.cancelled = true;
        self.outbox.push_back((None, encoded));
        Ok(true)
    }

    pub fn discard(&mut self, completion: Completion) -> Result<bool, SendError> {
        if completion.session != self.key {
            return Err(SendError::ForeignSession(completion.id));
        }
        let stream = StreamId::from(completion.id);
        let Some(&(_, deadline)) = self.streams.get(&stream) else {
            return Ok(false);
        };
        if !matches!(self.state, State::Ready { .. }) {
            return Ok(false);
        }
        self.issue(
            ops::StreamClose { stream },
            deadline,
            Origin::Session(Timer::Queued(
                deadline.unwrap_or(DeadlineMs::UNDATED_CLEANUP),
            )),
            usize::MAX,
        )?;
        self.streams.remove(&stream);
        self.closing.insert(stream);
        Ok(true)
    }

    fn arm_cleanups(&mut self, now: MonotonicMs) -> Option<(MonotonicMs, RequestId, Operation)> {
        if matches!(self.state, State::Closed(_)) {
            return None;
        }
        self.pending
            .iter_mut()
            .filter_map(|(id, pending)| match &mut pending.origin {
                Origin::Session(timer) => timer.arm(now).map(|due| (due, *id, pending.operation)),
                Origin::Caller => None,
            })
            .min_by_key(|(due, id, _)| (*due, *id))
    }

    pub fn poll_deadline(&mut self, now: MonotonicMs) -> Option<MonotonicMs> {
        self.arm_cleanups(now).map(|(due, _, _)| due)
    }

    pub fn expire_due(&mut self, now: MonotonicMs) -> Result<(), Violation> {
        let Some((_, request, operation)) =
            self.arm_cleanups(now).filter(|(due, _, _)| *due <= now)
        else {
            return Ok(());
        };
        let violation = Violation::Unanswered { request, operation };
        self.refuse(&violation);
        Err(violation)
    }

    pub fn poll_message(&mut self) -> Result<Option<FromAdapter>, Violation> {
        if let State::Closed(Some(violation)) = &self.state {
            return Err(violation.clone());
        }
        self.read().inspect_err(|violation| self.refuse(violation))
    }

    fn refuse(&mut self, violation: &Violation) {
        if let Ok(notice) = BrokerMessage::Violation(ViolationNotice::from(violation)).encode() {
            self.outbox.push_back((None, notice));
        }
        self.close(Some(violation.clone()));
    }

    fn read(&mut self) -> Result<Option<FromAdapter>, Violation> {
        while let Some(raw) = self.reader.next_message()? {
            let message = decode_from_adapter(&raw, |id| {
                self.pending.get(&id).map(|pending| pending.operation)
            })?;
            if let Some(surfaced) = self.apply(message)? {
                return Ok(Some(surfaced));
            }
        }
        Ok(None)
    }

    fn apply(&mut self, message: AdapterMessage) -> Result<Option<FromAdapter>, Violation> {
        let capabilities = match (&self.state, &message) {
            (State::AwaitingWelcome, AdapterMessage::Welcome(welcome)) => {
                let protocol = &welcome.protocol;
                if protocol.major != MAJOR || !self.offered.contains(&protocol.minor) {
                    return Err(Violation::InvalidHandshake {
                        detail: format!(
                            "the adapter chose {}.{}, which the broker did not offer",
                            protocol.major, protocol.minor
                        ),
                    });
                }
                self.state = State::Ready {
                    capabilities: welcome.capabilities,
                    engine: welcome.engine.clone(),
                    minor: protocol.minor,
                };
                return Ok(Some(FromAdapter::Welcomed(welcome.clone())));
            }
            (State::AwaitingWelcome, AdapterMessage::Refused(refused)) => {
                let refused = refused.clone();
                self.close(None);
                return Ok(Some(FromAdapter::Refused(refused)));
            }
            (
                State::AwaitingWelcome | State::Ready { .. } | State::Closed(_),
                AdapterMessage::Violation(notice),
            ) => {
                let notice = notice.clone();
                self.close(None);
                return Ok(Some(FromAdapter::Violation(notice)));
            }
            (
                State::Ready { capabilities, .. },
                AdapterMessage::Reply(_) | AdapterMessage::Event(_),
            ) => *capabilities,
            (
                State::AwaitingWelcome | State::Ready { .. } | State::Closed(_),
                AdapterMessage::Welcome(_)
                | AdapterMessage::Refused(_)
                | AdapterMessage::Reply(_)
                | AdapterMessage::Event(_),
            ) => {
                return Err(Violation::InvalidHandshake {
                    detail: "the adapter sent a message out of handshake order".into(),
                });
            }
        };
        match message {
            AdapterMessage::Reply(reply) => Ok(self.complete(reply)?.map(FromAdapter::Completed)),
            AdapterMessage::Event(event) => Ok(self
                .observe(capabilities, &event)?
                .then_some(FromAdapter::Event(event))),
            AdapterMessage::Welcome(_)
            | AdapterMessage::Refused(_)
            | AdapterMessage::Violation(_) => Err(invalid(
                "the adapter sent a handshake message after the handshake",
            )),
        }
    }

    fn complete(&mut self, reply: Reply) -> Result<Option<Completion>, Violation> {
        let pending = self.pending.remove(&reply.id).ok_or_else(|| {
            invalid(format!(
                "result for request {}, which is not pending",
                reply.id
            ))
        })?;
        let mut outcome = reply.outcome;
        if let (SessionEffect::ClosesStream(stream), Origin::Session(_)) =
            (&pending.effect, pending.origin)
        {
            self.closing.remove(stream);
        }
        if outcome.failure().is_none() {
            match pending.effect {
                SessionEffect::OpensStream(_) if pending.cancelled => {
                    let stream = StreamId::from(reply.id);
                    if self
                        .issue(
                            ops::StreamClose { stream },
                            pending.deadline,
                            Origin::Session(Timer::Queued(
                                pending.deadline.unwrap_or(DeadlineMs::UNDATED_CLEANUP),
                            )),
                            usize::MAX,
                        )
                        .is_ok()
                    {
                        self.closing.insert(stream);
                    }
                    outcome = pending.operation.failed(AdapterError::Cancelled);
                }
                SessionEffect::OpensStream(tab) => {
                    self.streams
                        .insert(StreamId::from(reply.id), (tab, pending.deadline));
                }
                SessionEffect::ClosesStream(stream) => {
                    self.streams.remove(&stream);
                }
                SessionEffect::None
                | SessionEffect::OpensHold(_)
                | SessionEffect::ReleasesHold(_) => {}
            }
        }
        Ok((pending.origin == Origin::Caller).then(|| Completion {
            id: reply.id,
            session: self.key,
            outcome: Box::new(outcome),
        }))
    }

    fn observe(&mut self, capabilities: Capabilities, event: &Event) -> Result<bool, Violation> {
        let name = event.name();
        if !capabilities.any_of(name.capabilities()) {
            return Err(invalid(format!(
                "the adapter declared no capability of event {name}"
            )));
        }
        match event {
            Event::StreamFrame { stream, .. } | Event::StreamEncoded { stream, .. }
                if self.closing.contains(stream) =>
            {
                return Ok(false);
            }
            Event::StreamEnded { stream, .. } if self.closing.remove(stream) => {
                return Ok(false);
            }
            Event::StreamFrame { stream, .. } | Event::StreamEncoded { stream, .. } => {
                if !self.streams.contains_key(stream) {
                    return Err(invalid(format!(
                        "{name} for stream {stream}, which is not open"
                    )));
                }
            }
            Event::StreamEnded { stream, .. } => {
                if self.streams.remove(stream).is_none() {
                    return Err(invalid(format!(
                        "stream_ended for stream {stream}, which is not open"
                    )));
                }
            }
            Event::InputVisible { request_id } => {
                if !self.pending.contains_key(request_id) {
                    return Err(invalid(format!(
                        "input_visible for request {request_id}, which is not pending"
                    )));
                }
            }
            Event::LaunchConfiguration { .. }
            | Event::MachineReport { .. }
            | Event::PageOpened { .. }
            | Event::TabNavigated { .. }
            | Event::DocumentChanged { .. }
            | Event::PageClosed { .. }
            | Event::PageLoaded { .. }
            | Event::NetworkRequestStarted { .. }
            | Event::NetworkRequestEnded { .. }
            | Event::PointerHeld { .. }
            | Event::DialogOpened { .. }
            | Event::DialogClosed { .. }
            | Event::DownloadStarted { .. }
            | Event::FileChooserOpened { .. }
            | Event::ExternalAppRequested { .. }
            | Event::PrintRequested { .. } => {}
        }
        Ok(true)
    }

    fn close(&mut self, violation: Option<Violation>) {
        self.state = State::Closed(violation);
    }

    pub fn connection_lost(&mut self) -> Lost {
        if !matches!(self.state, State::Closed(Some(_))) {
            self.close(None);
        }
        Lost {
            requests: core::mem::take(&mut self.pending)
                .into_iter()
                .filter(|(_, pending)| pending.origin == Origin::Caller)
                .map(|(id, pending)| (id, pending.operation))
                .collect(),
            streams: {
                self.closing.clear();
                self.transmitting.clear();
                core::mem::take(&mut self.streams).into_keys().collect()
            },
            holds: core::mem::take(&mut self.holds).into_keys().collect(),
        }
    }
}
