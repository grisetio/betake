use alloc::format;
use alloc::string::String;

use crate::events::EventName;
use crate::ids::{RequestId, StreamId};
use crate::ops::Operation;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error(transparent)]
    Frame(#[from] betake_protocol::Violation),
    #[error("attachments must be a positive integer when present")]
    InvalidAttachments,
    #[error(
        "declared frame of {declared} bytes takes the message past its {limit}-byte limit, {held} bytes held"
    )]
    MessageTooLarge {
        declared: usize,
        held: usize,
        limit: usize,
    },
    #[error("{detail}")]
    InvalidHandshake { detail: String },
    #[error("{detail}")]
    InvalidMessage { detail: String },
    #[error("{operation} request {request} is unanswered past its deadline")]
    Unanswered {
        request: RequestId,
        operation: Operation,
    },
}

impl Violation {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Frame(violation) => violation.reason(),
            Self::InvalidAttachments => "invalid_attachments",
            Self::MessageTooLarge { .. } => "frame_too_large",
            Self::InvalidHandshake { .. } => "invalid_handshake",
            Self::InvalidMessage { .. } => "invalid_message",
            Self::Unanswered { .. } => "unanswered_request",
        }
    }

    pub(crate) fn within(self, place: &str) -> Self {
        match self {
            Self::InvalidMessage { detail } => Self::InvalidMessage {
                detail: format!("{place}.{detail}"),
            },
            other @ (Self::Frame(_)
            | Self::InvalidAttachments
            | Self::MessageTooLarge { .. }
            | Self::InvalidHandshake { .. }
            | Self::Unanswered { .. }) => other,
        }
    }
}

pub(crate) fn invalid(detail: impl Into<String>) -> Violation {
    Violation::InvalidMessage {
        detail: detail.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    #[error(transparent)]
    Frame(#[from] betake_protocol::EncodeError),
    #[error("attachment of {bytes} bytes exceeds the {limit}-byte limit")]
    AttachmentTooLarge { bytes: usize, limit: usize },
    #[error("message of {bytes} bytes exceeds the {limit}-byte limit")]
    MessageTooLarge { bytes: usize, limit: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the handshake has not completed")]
    NotReady,
    #[error("the connection is closed")]
    Closed,
    #[error("request ids are exhausted")]
    RequestIdsExhausted,
    #[error("the adapter declared no capability of {0}")]
    Unsupported(Operation),
    #[error("this side declared no capability of event {0}")]
    EventNotDeclared(EventName),
    #[error("stream {0} is not open")]
    StreamNotOpen(StreamId),
    #[error("request {0} is not pending")]
    NotPending(RequestId),
    #[error("request {0} belongs to another session")]
    ForeignSession(RequestId),
    #[error("stream open {0} was cancelled and must not leave a stream behind")]
    CancelledStreamOpen(RequestId),
    #[error("{queued} bytes are already queued and the message would take them past {limit}")]
    QueueFull { queued: usize, limit: usize },
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

impl SendError {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NotReady => "not_ready",
            Self::Closed => "closed",
            Self::RequestIdsExhausted => "request_ids_exhausted",
            Self::Unsupported(_) => "unsupported_operation",
            Self::EventNotDeclared(_) => "event_not_declared",
            Self::StreamNotOpen(_) => "stream_not_open",
            Self::NotPending(_) => "not_pending",
            Self::ForeignSession(_) => "foreign_session",
            Self::CancelledStreamOpen(_) => "cancelled_stream_open",
            Self::QueueFull { .. } => "queue_full",
            Self::Encode(
                EncodeError::Frame(_)
                | EncodeError::AttachmentTooLarge { .. }
                | EncodeError::MessageTooLarge { .. },
            ) => "output_too_large",
        }
    }
}
