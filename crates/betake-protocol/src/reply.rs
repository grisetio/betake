use crate::clock::ClockError;
use crate::codes::{ErrorCode, StableErrorCode, UnstableErrorCode};
use crate::decode::Violation;
use crate::handshake::{HandshakeError, HelloError, SessionError, Welcome};
use crate::harness::HarnessError;
use crate::message::Message;
use crate::request::{Accepted, Failure, RequestError, RequestId, TerminalResult};
use crate::value::{JsonString, Object, Value};
use crate::version::NegotiationError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidMessage {
    #[error("{reason}: {violation}", reason = .0.reason(), violation = .0)]
    Frame(#[from] Violation),
    #[error("invalid_handshake: {0}")]
    Handshake(#[from] HandshakeError),
    #[error("invalid_request: {0}")]
    Request(#[from] RequestError),
    #[error("invalid_request: {0}")]
    Clock(#[from] ClockError),
    #[error("invalid_request: {0}")]
    Harness(#[from] HarnessError),
}

impl InvalidMessage {
    fn detail(&self) -> JsonString {
        match self {
            Self::Request(RequestError::Arguments(refusal)) => {
                let mut units: Vec<u16> = "invalid_request: ".encode_utf16().collect();
                units.extend_from_slice(refusal.units());
                JsonString::from_units(units)
            }
            Self::Frame(_)
            | Self::Handshake(_)
            | Self::Request(_)
            | Self::Clock(_)
            | Self::Harness(_) => JsonString::from(self.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("peer was not accepted")]
    PeerNotAccepted,
    #[error(transparent)]
    Invalid(#[from] InvalidMessage),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Negotiation(#[from] NegotiationError),
}

impl Refusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PeerNotAccepted => UnstableErrorCode::AuthenticationFailed.into(),
            Self::Invalid(_) => UnstableErrorCode::ProtocolViolation.into(),
            Self::Session(_) => StableErrorCode::InvalidSession.into(),
            Self::Negotiation(error) => error.code().into(),
        }
    }

    pub fn to_reply(&self) -> ErrorReply {
        ErrorReply {
            code: self.code(),
            detail: match self {
                Self::Invalid(invalid) => invalid.detail(),
                Self::PeerNotAccepted | Self::Session(_) | Self::Negotiation(_) => {
                    JsonString::from(self.to_string())
                }
            },
            extra: Object::new(),
        }
    }
}

impl From<Violation> for Refusal {
    fn from(violation: Violation) -> Self {
        Self::Invalid(violation.into())
    }
}

impl From<HandshakeError> for Refusal {
    fn from(error: HandshakeError) -> Self {
        Self::Invalid(error.into())
    }
}

impl From<RequestError> for Refusal {
    fn from(error: RequestError) -> Self {
        Self::Invalid(error.into())
    }
}

impl From<ClockError> for Refusal {
    fn from(error: ClockError) -> Self {
        Self::Invalid(error.into())
    }
}

impl From<HarnessError> for Refusal {
    fn from(error: HarnessError) -> Self {
        Self::Invalid(error.into())
    }
}

impl From<HelloError> for Refusal {
    fn from(error: HelloError) -> Self {
        match error {
            HelloError::Handshake(error) => error.into(),
            HelloError::Session(error) => error.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorReply {
    pub code: ErrorCode,
    pub detail: JsonString,
    pub extra: Object,
}

impl ErrorReply {
    const FIELDS: [&str; 2] = ["type", "error"];

    pub fn new(failure: &Failure) -> Self {
        Self {
            code: failure.code.clone(),
            detail: failure.detail.text().clone(),
            extra: Object::new(),
        }
    }

    pub fn parse(message: &Object) -> Option<Result<Self, ReplyError>> {
        if !message.string("type").is_some_and(|kind| kind.is("error")) {
            return None;
        }
        let error = message.object("error");
        let code = error.and_then(|error| error.string("code"));
        let detail = error.and_then(|error| error.string("detail"));
        Some(match (code, detail) {
            (Some(code), Some(detail)) => Ok(Self {
                code: ErrorCode::parse(code),
                detail: detail.clone(),
                extra: message.without(&Self::FIELDS),
            }),
            (Some(_) | None, Some(_) | None) => Err(ReplyError::MalformedError),
        })
    }
}

impl Message for ErrorReply {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("error")));
        object.insert(
            "error",
            Failure::error_value(&self.code, self.detail.clone()),
        );
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("broker sent a malformed error")]
    MalformedError,
    #[error("broker sent an invalid protocol message: {0}")]
    Invalid(#[from] InvalidMessage),
    #[error("broker accepted a different request")]
    AcceptedAnotherRequest,
    #[error("broker returned a different request")]
    ReturnedAnotherRequest,
}

impl From<Violation> for ReplyError {
    fn from(violation: Violation) -> Self {
        Self::Invalid(violation.into())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply<T> {
    Message(T),
    Error(ErrorReply),
}

fn reply<T, E: Into<InvalidMessage>>(
    message: &Object,
    parse: impl FnOnce(&Object) -> Result<T, E>,
) -> Result<Reply<T>, ReplyError> {
    match ErrorReply::parse(message) {
        Some(error) => error.map(Reply::Error),
        None => parse(message)
            .map(Reply::Message)
            .map_err(|error| ReplyError::Invalid(error.into())),
    }
}

pub fn welcome_reply(message: &Object) -> Result<Reply<Welcome>, ReplyError> {
    reply(message, Welcome::parse)
}

pub fn accepted_reply(message: &Object, sent: &RequestId) -> Result<Reply<Accepted>, ReplyError> {
    match reply(message, Accepted::parse)? {
        Reply::Message(accepted) if accepted.request_id != *sent => {
            Err(ReplyError::AcceptedAnotherRequest)
        }
        reply @ (Reply::Message(_) | Reply::Error(_)) => Ok(reply),
    }
}

pub fn result_reply(
    message: &Object,
    sent: &RequestId,
) -> Result<Reply<TerminalResult>, ReplyError> {
    match reply(message, TerminalResult::parse)? {
        Reply::Message(result) if result.request_id != *sent => {
            Err(ReplyError::ReturnedAnotherRequest)
        }
        reply @ (Reply::Message(_) | Reply::Error(_)) => Ok(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::Refusal;
    use crate::request::RequestError;
    use crate::value::JsonString;

    #[test]
    fn an_argument_refusal_keeps_a_lone_surrogate_in_its_detail() {
        let mut refusal: Vec<u16> = "unknown arguments: ".encode_utf16().collect();
        refusal.push(0xDC80);
        let reply =
            Refusal::from(RequestError::Arguments(JsonString::from_units(refusal))).to_reply();
        let mut expected: Vec<u16> = "invalid_request: unknown arguments: "
            .encode_utf16()
            .collect();
        expected.push(0xDC80);
        assert_eq!(expected.as_slice(), reply.detail.units());
    }
}
