use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use betake_protocol::{Object, Value};

use crate::error::{EncodeError, Violation, invalid};
use crate::events::{Event, EventName};
use crate::framing::{ATTACHMENTS, Encoded, RawMessage};
use crate::ids::{DeadlineMs, RequestId};
use crate::ops::{AnyCall, AnyOutcome, Operation};
use crate::types::{Capabilities, EngineInfo, ProtocolChoice, ProtocolOffer, RefusalError};
use crate::wire::{
    AttachmentsIn, AttachmentsOut, Fields, Shape, Wire, expect_keys, impl_fields, read_field,
    string_value, text,
};

pub const PROTOCOL: &str = "betake-adapter";
pub const INCOMPATIBLE_PROTOCOL: &str = "incompatible_protocol";
pub const MAJOR: i64 = 4;
pub const MINORS: &[i64] = &[0, 1];

macro_rules! message_fields {
    ($(#[$meta:meta])* $name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $(pub $field: $ty,)*
        }

        impl_fields!($name { $($field : $ty),* });
    };
}

message_fields!(Hello {
    protocol: ProtocolOffer
});
message_fields!(Welcome {
    protocol: ProtocolChoice,
    engine: EngineInfo,
    capabilities: Capabilities,
});
message_fields!(Refused {
    error: RefusalError
});
message_fields!(Cancel {
    request_id: RequestId
});
message_fields!(ViolationNotice {
    reason: String,
    detail: String,
});

impl Hello {
    pub fn new(minors: Vec<i64>) -> Self {
        Self {
            protocol: ProtocolOffer {
                name: PROTOCOL.into(),
                major: MAJOR,
                minors,
            },
        }
    }
}

impl Refused {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            error: RefusalError {
                code: INCOMPATIBLE_PROTOCOL.into(),
                detail: detail.into(),
            },
        }
    }
}

impl From<&Violation> for ViolationNotice {
    fn from(violation: &Violation) -> Self {
        Self {
            reason: violation.reason().into(),
            detail: format!("{violation}"),
        }
    }
}

pub fn negotiate(offer: &ProtocolOffer, supported: &[i64]) -> Result<ProtocolChoice, Refused> {
    let minor = offer
        .minors
        .iter()
        .filter(|minor| supported.contains(minor))
        .max()
        .copied();
    match minor {
        Some(minor) if offer.major == MAJOR => Ok(ProtocolChoice {
            name: PROTOCOL.into(),
            major: MAJOR,
            minor,
        }),
        Some(_) | None => Err(Refused::new(format!(
            "the adapter speaks major {MAJOR} with minors {supported:?}, the broker offered major {} with minors {:?}",
            offer.major, offer.minors
        ))),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: RequestId,
    pub deadline: Option<DeadlineMs>,
    pub call: AnyCall,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub id: RequestId,
    pub outcome: AnyOutcome,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BrokerMessage {
    Hello(Hello),
    Request(Request),
    Cancel(Cancel),
    Violation(ViolationNotice),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdapterMessage {
    Welcome(Welcome),
    Refused(Refused),
    Reply(Reply),
    Event(Event),
    Violation(ViolationNotice),
}

pub const REQUEST_FIELDS: [&str; 4] = ["request_id", "operation", "deadline_ms", "arguments"];
pub const RESULT_FIELDS: [&str; 4] = ["request_id", "status", "result", "error"];
pub const EVENT_FIELDS: [&str; 2] = ["event", "data"];
const TYPE: &str = "type";

pub fn envelope_fields() -> Vec<(&'static str, Vec<&'static str>)> {
    let names =
        |shapes: Vec<(&'static str, Shape)>| shapes.into_iter().map(|(name, _)| name).collect();
    alloc::vec![
        ("request", REQUEST_FIELDS.to_vec()),
        ("cancel", names(Cancel::field_shapes())),
        ("result", RESULT_FIELDS.to_vec()),
        ("event", EVENT_FIELDS.to_vec()),
        ("violation", names(ViolationNotice::field_shapes())),
    ]
}

pub fn handshake_fields() -> Vec<(&'static str, Vec<(&'static str, Shape)>)> {
    alloc::vec![
        ("hello", Hello::field_shapes()),
        ("welcome", Welcome::field_shapes()),
        ("refused", Refused::field_shapes()),
    ]
}

fn start(kind: &str) -> Object {
    let mut object = Object::new();
    object.insert(TYPE, string_value(kind));
    object
}

fn fields_message(kind: &str, fields: &impl Fields) -> Result<Encoded, EncodeError> {
    let mut object = start(kind);
    let mut out = AttachmentsOut::default();
    fields.write_fields(&mut object, &mut out);
    Encoded::new(object, out)
}

impl Request {
    pub fn encode(&self) -> Result<Encoded, EncodeError> {
        let mut object = start("request");
        let mut out = AttachmentsOut::default();
        object.insert("request_id", self.id.to_wire(&mut out));
        object.insert("operation", self.call.operation().to_wire(&mut out));
        object.insert("deadline_ms", self.deadline.to_wire(&mut out));
        object.insert("arguments", self.call.write_arguments(&mut out));
        Encoded::new(object, out)
    }
}

impl Reply {
    pub fn encode(&self) -> Result<Encoded, EncodeError> {
        let mut object = start("result");
        let mut out = AttachmentsOut::default();
        object.insert("request_id", self.id.to_wire(&mut out));
        self.outcome.write(&mut object, &mut out);
        Encoded::new(object, out)
    }
}

impl Event {
    pub fn encode(&self) -> Result<Encoded, EncodeError> {
        let mut object = start("event");
        let mut out = AttachmentsOut::default();
        object.insert("event", self.name().to_wire(&mut out));
        object.insert("data", self.write_data(&mut out));
        Encoded::new(object, out)
    }
}

impl BrokerMessage {
    pub fn encode(&self) -> Result<Encoded, EncodeError> {
        match self {
            Self::Hello(hello) => fields_message("hello", hello),
            Self::Request(request) => request.encode(),
            Self::Cancel(cancel) => fields_message("cancel", cancel),
            Self::Violation(notice) => fields_message("violation", notice),
        }
    }
}

impl AdapterMessage {
    pub fn encode(&self) -> Result<Encoded, EncodeError> {
        match self {
            Self::Welcome(welcome) => fields_message("welcome", welcome),
            Self::Refused(refused) => fields_message("refused", refused),
            Self::Reply(reply) => reply.encode(),
            Self::Event(event) => event.encode(),
            Self::Violation(notice) => fields_message("violation", notice),
        }
    }
}

struct Envelope<'a> {
    kind: String,
    object: &'a Object,
    extra: &'static [&'static str],
    input: AttachmentsIn,
}

impl<'a> Envelope<'a> {
    fn open(raw: &'a RawMessage) -> Result<Self, Violation> {
        let kind = match raw.object.get(TYPE) {
            Some(value) => text(value).map_err(|violation| violation.within(TYPE))?,
            None => String::new(),
        };
        Ok(Self {
            kind,
            object: &raw.object,
            extra: if raw.attachments.is_empty() {
                &[TYPE]
            } else {
                &[TYPE, ATTACHMENTS]
            },
            input: AttachmentsIn::new(raw.attachments.clone()),
        })
    }

    fn fields<T: Fields>(&mut self) -> Result<T, Violation> {
        T::read_fields(self.object, &mut self.input, self.extra)
            .map_err(|violation| violation.within(&self.kind))
    }

    fn close<T>(self, message: T) -> Result<T, Violation> {
        self.input.finish().map(|()| message)
    }

    fn unknown(&self, side: &str) -> Violation {
        invalid(format!("{:?} is not a message the {side} sends", self.kind))
    }
}

fn speaks(name: &str) -> Result<(), Violation> {
    if name == PROTOCOL {
        Ok(())
    } else {
        Err(invalid(format!("the peer speaks {name}, not {PROTOCOL}")))
    }
}

pub fn decode_from_broker(raw: &RawMessage) -> Result<BrokerMessage, Violation> {
    let mut envelope = Envelope::open(raw)?;
    let message = match envelope.kind.as_str() {
        "hello" => {
            let hello: Hello = envelope.fields()?;
            speaks(&hello.protocol.name)?;
            BrokerMessage::Hello(hello)
        }
        "request" => {
            let object = envelope.object;
            expect_keys(object, &REQUEST_FIELDS, envelope.extra)?;
            let input = &mut envelope.input;
            let id = read_field(object, "request_id", input)?;
            let operation: Operation = read_field(object, "operation", input)?;
            let deadline = read_field(object, "deadline_ms", input)?;
            let arguments = object
                .get("arguments")
                .ok_or_else(|| invalid("request.arguments is missing"))?;
            let call = AnyCall::read(operation, arguments, input)?;
            BrokerMessage::Request(Request { id, deadline, call })
        }
        "cancel" => BrokerMessage::Cancel(envelope.fields()?),
        "violation" => BrokerMessage::Violation(envelope.fields()?),
        _ => return Err(envelope.unknown("broker")),
    };
    envelope.close(message)
}

pub fn decode_from_adapter(
    raw: &RawMessage,
    pending: impl Fn(RequestId) -> Option<Operation>,
) -> Result<AdapterMessage, Violation> {
    let mut envelope = Envelope::open(raw)?;
    let message = match envelope.kind.as_str() {
        "welcome" => {
            let welcome: Welcome = envelope.fields()?;
            speaks(&welcome.protocol.name)?;
            AdapterMessage::Welcome(welcome)
        }
        "refused" => AdapterMessage::Refused(envelope.fields()?),
        "result" => {
            let object = envelope.object;
            let id: RequestId = read_field(object, "request_id", &mut envelope.input)?;
            let operation = pending(id)
                .ok_or_else(|| invalid(format!("result for request {id}, which is not pending")))?;
            let mut extra = Vec::from(envelope.extra);
            extra.push("request_id");
            let outcome = AnyOutcome::read(operation, object, &mut envelope.input, &extra)?;
            AdapterMessage::Reply(Reply { id, outcome })
        }
        "event" => {
            let object = envelope.object;
            expect_keys(object, &EVENT_FIELDS, envelope.extra)?;
            let name: EventName = read_field(object, "event", &mut envelope.input)?;
            let data = object
                .get("data")
                .ok_or_else(|| invalid("event.data is missing"))?;
            AdapterMessage::Event(Event::read_data(name, data, &mut envelope.input)?)
        }
        "violation" => AdapterMessage::Violation(envelope.fields()?),
        _ => return Err(envelope.unknown("adapter")),
    };
    envelope.close(message)
}

pub(crate) fn decode_value<T: Wire>(
    value: &Value,
    attachments: Vec<bytes::Bytes>,
) -> Result<T, Violation> {
    let mut input = AttachmentsIn::new(attachments);
    let decoded = T::from_wire(value, &mut input)?;
    input.finish().map(|()| decoded)
}

pub(crate) fn encode_value<T: Wire>(value: &T) -> (Value, Vec<bytes::Bytes>) {
    let mut out = AttachmentsOut::default();
    let encoded = value.to_wire(&mut out);
    (encoded, out.into_inner())
}
