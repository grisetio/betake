#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod adapter;
mod broker;
mod error;
pub mod events;
mod framing;
mod ids;
mod json;
mod message;
pub mod ops;
pub mod reflect;
mod secret;
pub mod types;
mod wire;

pub use adapter::{AdapterSession, FromBroker};
pub use betake_protocol::{FiniteF64, MAX_FRAME_BYTES, Object, Value};
pub use broker::{BrokerSession, Completion, FromAdapter, Lost, MonotonicMs, Ticket};
pub use bytes::{Bytes, BytesMut};
pub use error::{EncodeError, SendError, Violation};
pub use events::{Event, EventName};
pub use framing::{Encoded, FrameReader, MAX_MESSAGE_BYTES, RawMessage};
pub use ids::{
    DeadlineMs, ElementTarget, FrameLimit, HoldId, MessageLimit, RequestId, StreamId, TabId,
};
pub use json::{IntegerBeyond64Bits, Json, JsonArray, JsonObject};
pub use message::{
    AdapterMessage, BrokerMessage, Cancel, Hello, INCOMPATIBLE_PROTOCOL, MAJOR, MINORS, PROTOCOL,
    Refused, Reply, Request, ViolationNotice, Welcome, decode_from_adapter, decode_from_broker,
    envelope_fields, handshake_fields, negotiate,
};
pub use ops::{
    AnyCall, AnyOutcome, Call, Incoming, Operation, Outcome, Received, Responder, SessionEffect,
};
pub use secret::SecretText;
pub use wire::{AttachmentsIn, AttachmentsOut, Definition, Named, Shape, Wire};
