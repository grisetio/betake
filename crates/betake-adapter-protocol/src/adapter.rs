use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::vec::Vec;

use bytes::BytesMut;

use crate::error::{SendError, Violation, invalid};
use crate::events::Event;
use crate::framing::{Encoded, FrameReader};
use crate::ids::{HoldId, RequestId, SessionKey, StreamId, TabId};
use crate::message::{
    AdapterMessage, BrokerMessage, Refused, Reply, Request, ViolationNotice, Welcome,
    decode_from_broker, negotiate,
};
use crate::ops::{AnyOutcome, Call, Operation, Outcome, Received, Responder, SessionEffect};
use crate::types::{
    AdapterError, Capabilities, EngineInfo, ErrorCode, PlainFailure, ProtocolChoice,
};

#[derive(Debug)]
pub enum FromBroker {
    Welcomed(ProtocolChoice),
    Refused(Refused),
    Call(Received),
    Cancel(RequestId),
    Violation(ViolationNotice),
}

#[derive(Debug)]
struct Pending {
    effect: SessionEffect,
    cancelled: bool,
}

#[derive(Debug)]
enum State {
    AwaitingHello,
    Ready,
    Closed(Option<Violation>),
}

#[derive(Debug)]
pub struct AdapterSession {
    key: SessionKey,
    reader: FrameReader,
    outbox: VecDeque<Encoded>,
    engine: EngineInfo,
    capabilities: Capabilities,
    minors: Vec<i64>,
    state: State,
    last_id: Option<RequestId>,
    pending: BTreeMap<RequestId, Pending>,
    streams: BTreeMap<StreamId, TabId>,
    holds: BTreeMap<HoldId, TabId>,
}

impl AdapterSession {
    pub fn new(engine: EngineInfo, capabilities: Capabilities, minors: Vec<i64>) -> Self {
        Self {
            key: SessionKey::fresh(),
            reader: FrameReader::default(),
            outbox: VecDeque::new(),
            engine,
            capabilities,
            minors,
            state: State::AwaitingHello,
            last_id: None,
            pending: BTreeMap::new(),
            streams: BTreeMap::new(),
            holds: BTreeMap::new(),
        }
    }

    pub fn buffer_mut(&mut self) -> &mut BytesMut {
        self.reader.buffer_mut()
    }

    pub fn extend(&mut self, data: &[u8]) {
        self.reader.extend(data);
    }

    pub fn poll_transmit(&mut self) -> Option<Encoded> {
        self.outbox.pop_front()
    }

    pub fn is_holding(&self, tab: &TabId) -> bool {
        self.holds.values().any(|held| held == tab)
    }

    pub fn is_stream_open(&self, stream: StreamId) -> bool {
        self.streams.contains_key(&stream)
    }

    pub fn is_cancelled(&self, id: RequestId) -> bool {
        self.pending
            .get(&id)
            .is_some_and(|pending| pending.cancelled)
    }

    pub fn poll_message(&mut self) -> Result<Option<FromBroker>, Violation> {
        if let State::Closed(Some(violation)) = &self.state {
            return Err(violation.clone());
        }
        self.read().inspect_err(|violation| {
            if let Ok(notice) = AdapterMessage::Violation(ViolationNotice::from(violation)).encode()
            {
                self.outbox.push_back(notice);
            }
            self.state = State::Closed(Some(violation.clone()));
        })
    }

    fn read(&mut self) -> Result<Option<FromBroker>, Violation> {
        while let Some(raw) = self.reader.next_message()? {
            let message = decode_from_broker(&raw)?;
            if let Some(surfaced) = self.apply(message)? {
                return Ok(Some(surfaced));
            }
        }
        Ok(None)
    }

    fn queue(&mut self, message: &AdapterMessage) -> Result<(), Violation> {
        let encoded = message
            .encode()
            .map_err(|error| invalid(format!("the reply cannot be encoded: {error}")))?;
        self.outbox.push_back(encoded);
        Ok(())
    }

    fn apply(&mut self, message: BrokerMessage) -> Result<Option<FromBroker>, Violation> {
        match (&self.state, message) {
            (State::AwaitingHello, BrokerMessage::Hello(hello)) => {
                match negotiate(&hello.protocol, &self.minors) {
                    Ok(choice) => {
                        self.queue(&AdapterMessage::Welcome(Welcome {
                            protocol: choice.clone(),
                            engine: self.engine.clone(),
                            capabilities: self.capabilities,
                        }))?;
                        self.state = State::Ready;
                        Ok(Some(FromBroker::Welcomed(choice)))
                    }
                    Err(refused) => {
                        self.queue(&AdapterMessage::Refused(refused.clone()))?;
                        self.state = State::Closed(None);
                        Ok(Some(FromBroker::Refused(refused)))
                    }
                }
            }
            (
                State::AwaitingHello | State::Ready | State::Closed(_),
                BrokerMessage::Violation(notice),
            ) => {
                self.state = State::Closed(None);
                Ok(Some(FromBroker::Violation(notice)))
            }
            (State::Ready, BrokerMessage::Request(request)) => self.receive(request),
            (State::Ready, BrokerMessage::Cancel(cancel)) => {
                let id = cancel.request_id;
                Ok(self
                    .pending
                    .get_mut(&id)
                    .filter(|pending| !pending.cancelled)
                    .map(|pending| {
                        pending.cancelled = true;
                        FromBroker::Cancel(id)
                    }))
            }
            (
                State::AwaitingHello | State::Ready | State::Closed(_),
                BrokerMessage::Hello(_) | BrokerMessage::Request(_) | BrokerMessage::Cancel(_),
            ) => Err(Violation::InvalidHandshake {
                detail: "the broker sent a message out of handshake order".into(),
            }),
        }
    }

    fn receive(&mut self, request: Request) -> Result<Option<FromBroker>, Violation> {
        if self.last_id.is_some_and(|last| request.id <= last) {
            return Err(invalid(format!(
                "request id {} does not follow {}",
                request.id,
                self.last_id.map_or(0, RequestId::get)
            )));
        }
        self.last_id = Some(request.id);
        let operation = request.call.operation();
        if !self.capabilities.any_of(operation.capabilities()) {
            self.queue(&AdapterMessage::Reply(Reply {
                id: request.id,
                outcome: unsupported(operation),
            }))?;
            return Ok(None);
        }
        let effect = request.call.effect();
        match &effect {
            SessionEffect::OpensHold(tab) => {
                self.holds.insert(HoldId::from(request.id), tab.clone());
            }
            SessionEffect::ReleasesHold(hold) => {
                self.holds.remove(hold);
            }
            SessionEffect::None
            | SessionEffect::OpensStream(_)
            | SessionEffect::ClosesStream(_) => {}
        }
        self.pending.insert(
            request.id,
            Pending {
                effect,
                cancelled: false,
            },
        );
        Ok(Some(FromBroker::Call(request.call.receive(
            request.id,
            request.deadline,
            self.key,
        ))))
    }

    pub fn answer<C: Call>(
        &mut self,
        responder: Responder<C>,
        outcome: Outcome<C::Output>,
    ) -> Result<(), SendError> {
        let id = responder.id();
        if responder.session != self.key {
            return Err(SendError::ForeignSession(id));
        }
        let pending = self.pending.remove(&id).ok_or(SendError::NotPending(id))?;
        let mut refusal = None;
        let outcome = match (&pending.effect, outcome) {
            (SessionEffect::OpensStream(_), Ok(_)) if pending.cancelled => {
                refusal = Some(SendError::CancelledStreamOpen(id));
                Err(AdapterError::Cancelled)
            }
            (SessionEffect::OpensStream(tab), Ok(value)) => {
                self.streams.insert(StreamId::from(id), tab.clone());
                Ok(value)
            }
            (SessionEffect::ClosesStream(stream), Ok(value)) => {
                self.streams.remove(stream);
                Ok(value)
            }
            (
                SessionEffect::None
                | SessionEffect::OpensHold(_)
                | SessionEffect::ReleasesHold(_)
                | SessionEffect::OpensStream(_)
                | SessionEffect::ClosesStream(_),
                outcome,
            ) => outcome,
        };
        let encoded = AdapterMessage::Reply(Reply {
            id,
            outcome: C::wrap(outcome),
        })
        .encode();
        match encoded {
            Ok(encoded) => self.outbox.push_back(encoded),
            Err(error) => {
                if let Ok(fallback) = AdapterMessage::Reply(Reply {
                    id,
                    outcome: C::wrap(Err(AdapterError::Failed(PlainFailure {
                        code: ErrorCode::OutputTooLarge,
                        detail: "the result exceeds the adapter frame or message limit".into(),
                    }))),
                })
                .encode()
                {
                    self.outbox.push_back(fallback);
                }
                return Err(error.into());
            }
        }
        refusal.map_or(Ok(()), Err)
    }

    pub fn event(&mut self, event: Event) -> Result<(), SendError> {
        match self.state {
            State::Ready => {}
            State::AwaitingHello => return Err(SendError::NotReady),
            State::Closed(_) => return Err(SendError::Closed),
        }
        let name = event.name();
        if !self.capabilities.any_of(name.capabilities()) {
            return Err(SendError::EventNotDeclared(name));
        }
        match &event {
            Event::StreamFrame { stream, .. }
            | Event::StreamEncoded { stream, .. }
            | Event::StreamEnded { stream, .. } => {
                if !self.streams.contains_key(stream) {
                    return Err(SendError::StreamNotOpen(*stream));
                }
            }
            Event::InputVisible { request_id } => {
                if !self.pending.contains_key(request_id) {
                    return Err(SendError::NotPending(*request_id));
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
        let encoded = event.encode()?;
        if let Event::StreamEnded { stream, .. } = &event {
            self.streams.remove(stream);
        }
        self.outbox.push_back(encoded);
        Ok(())
    }
}

fn unsupported(operation: Operation) -> AnyOutcome {
    let failure = AdapterError::Failed(PlainFailure {
        code: ErrorCode::UnsupportedOperation,
        detail: format!("this adapter does not support {operation}"),
    });
    operation.failed(failure)
}
