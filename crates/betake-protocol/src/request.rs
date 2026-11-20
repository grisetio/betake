use std::fmt;

use crate::codes::{ErrorCode, WarningCode};
use crate::debug::{DebugTrace, DebugTraceError};
use crate::message::Message;
use crate::value::{JsonString, NonEmptyText, Object, Value};
use crate::wire_enum::wire_enum;

wire_enum! {
    pub enum Status {
        Succeeded = "succeeded",
        Failed = "failed",
    }
}

pub const MAX_REQUEST_ID_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error("expected message type 'request'")]
    NotRequest,
    #[error("expected message type 'accepted'")]
    NotAccepted,
    #[error("expected message type 'result'")]
    NotResult,
    #[error("arguments must be an object")]
    ArgumentsNotObject,
    #[error("debug must be a boolean")]
    DebugNotBoolean,
    #[error("request_id must be a non-empty string")]
    RequestIdEmpty,
    #[error("request_id must be valid Unicode")]
    RequestIdNotUnicode,
    #[error("request_id exceeds the {MAX_REQUEST_ID_BYTES}-byte UTF-8 limit")]
    RequestIdTooLong,
    #[error("operation must be a non-empty string")]
    OperationEmpty,
    #[error("warnings must be an array")]
    WarningsNotArray,
    #[error("each warning must be an object")]
    WarningNotObject,
    #[error("warning code must be non-empty")]
    WarningCodeEmpty,
    #[error("warning detail must be non-empty")]
    WarningDetailEmpty,
    #[error(transparent)]
    Debug(#[from] DebugTraceError),
    #[error("a succeeded result must contain a result object")]
    ResultNotObject,
    #[error("a failed result must contain an error object")]
    ErrorNotObject,
    #[error("error code must be non-empty")]
    ErrorCodeEmpty,
    #[error("error detail must be non-empty")]
    ErrorDetailEmpty,
    #[error("result status must be 'succeeded' or 'failed'")]
    UnknownStatus,
    #[error("debug is not available for this operation")]
    DebugUnavailable,
    #[error("{0}")]
    Arguments(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(String);

impl RequestId {
    pub fn new(text: &JsonString) -> Result<Self, RequestError> {
        if text.is_empty() {
            return Err(RequestError::RequestIdEmpty);
        }
        let id = text.to_utf8().ok_or(RequestError::RequestIdNotUnicode)?;
        if id.len() > MAX_REQUEST_ID_BYTES {
            return Err(RequestError::RequestIdTooLong);
        }
        Ok(Self(id))
    }

    fn field(fields: &Object) -> Result<Self, RequestError> {
        let text = NonEmptyText::from_value(fields.get("request_id"))
            .ok_or(RequestError::RequestIdEmpty)?;
        Self::new(text.text())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn to_value(&self) -> Value {
        Value::String(JsonString::from(self.0.as_str()))
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn require_type(fields: &Object, expected: &str, error: RequestError) -> Result<(), RequestError> {
    match fields.string("type") {
        Some(text) if text.is(expected) => Ok(()),
        Some(_) | None => Err(error),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub request_id: RequestId,
    pub operation: NonEmptyText,
    pub arguments: Object,
    pub debug: bool,
    pub extra: Object,
}

impl Request {
    const FIELDS: [&str; 5] = ["type", "request_id", "operation", "arguments", "debug"];

    pub fn parse(fields: &Object) -> Result<Self, RequestError> {
        require_type(fields, "request", RequestError::NotRequest)?;
        let arguments = fields
            .object("arguments")
            .ok_or(RequestError::ArgumentsNotObject)?;
        let debug = match fields.get("debug") {
            None => false,
            Some(Value::Bool(debug)) => *debug,
            Some(
                Value::Null
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(RequestError::DebugNotBoolean),
        };
        let request_id = RequestId::field(fields)?;
        let operation = NonEmptyText::from_value(fields.get("operation"))
            .ok_or(RequestError::OperationEmpty)?;
        Ok(Self {
            request_id,
            operation,
            arguments: arguments.clone(),
            debug,
            extra: fields.without(&Self::FIELDS),
        })
    }
}

impl Message for Request {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("request")));
        object.insert("request_id", self.request_id.to_value());
        object.insert("operation", Value::from(&self.operation));
        object.insert("arguments", Value::Object(self.arguments.clone()));
        if self.debug {
            object.insert("debug", Value::Bool(true));
        }
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    pub request_id: RequestId,
    pub extra: Object,
}

impl Accepted {
    const FIELDS: [&str; 2] = ["type", "request_id"];

    pub fn new(request_id: RequestId) -> Self {
        Self {
            request_id,
            extra: Object::new(),
        }
    }

    pub fn parse(fields: &Object) -> Result<Self, RequestError> {
        require_type(fields, "accepted", RequestError::NotAccepted)?;
        Ok(Self {
            request_id: RequestId::field(fields)?,
            extra: fields.without(&Self::FIELDS),
        })
    }
}

impl Message for Accepted {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("accepted")));
        object.insert("request_id", self.request_id.to_value());
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub code: WarningCode,
    pub detail: NonEmptyText,
    pub fields: Object,
}

impl Warning {
    const FIELDS: [&str; 2] = ["code", "detail"];

    fn parse(value: &Value) -> Result<Self, RequestError> {
        let Value::Object(warning) = value else {
            return Err(RequestError::WarningNotObject);
        };
        let code = warning
            .string("code")
            .and_then(WarningCode::parse)
            .ok_or(RequestError::WarningCodeEmpty)?;
        let detail = NonEmptyText::from_value(warning.get("detail"))
            .ok_or(RequestError::WarningDetailEmpty)?;
        Ok(Self {
            code,
            detail,
            fields: warning.without(&Self::FIELDS),
        })
    }

    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("code", Value::String(self.code.text()));
        object.insert("detail", Value::from(&self.detail));
        object.extend(&self.fields.without(&Self::FIELDS));
        Value::Object(object)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub code: ErrorCode,
    pub detail: NonEmptyText,
}

impl Failure {
    fn parse(error: &Object) -> Result<Self, RequestError> {
        let code = error
            .string("code")
            .map(ErrorCode::parse)
            .filter(|code| !code.is_empty())
            .ok_or(RequestError::ErrorCodeEmpty)?;
        let detail =
            NonEmptyText::from_value(error.get("detail")).ok_or(RequestError::ErrorDetailEmpty)?;
        Ok(Self { code, detail })
    }

    pub(crate) fn error_value(code: &ErrorCode, detail: JsonString) -> Value {
        let mut error = Object::new();
        error.insert("code", Value::from(code));
        error.insert("detail", Value::String(detail));
        Value::Object(error)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Succeeded(Object),
    Failed(Failure),
}

impl Outcome {
    pub fn status(&self) -> Status {
        match self {
            Self::Succeeded(_) => Status::Succeeded,
            Self::Failed(_) => Status::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TerminalResult {
    pub request_id: RequestId,
    pub outcome: Outcome,
    pub warnings: Vec<Warning>,
    pub debug: Option<DebugTrace>,
    pub extra: Object,
}

impl TerminalResult {
    const FIELDS: [&str; 7] = [
        "type",
        "request_id",
        "status",
        "result",
        "error",
        "warnings",
        "debug",
    ];

    pub fn new(request_id: RequestId, outcome: Outcome) -> Self {
        Self {
            request_id,
            outcome,
            warnings: Vec::new(),
            debug: None,
            extra: Object::new(),
        }
    }

    pub fn parse(fields: &Object) -> Result<Self, RequestError> {
        require_type(fields, "result", RequestError::NotResult)?;
        let request_id = RequestId::field(fields)?;
        let warnings = match fields.get("warnings") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                items.iter().map(Warning::parse).collect::<Result<_, _>>()?
            }
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Object(_),
            ) => return Err(RequestError::WarningsNotArray),
        };
        let debug = fields.present("debug").map(DebugTrace::parse).transpose()?;
        let status = fields
            .string("status")
            .and_then(Status::from_json)
            .ok_or(RequestError::UnknownStatus)?;
        let outcome = match status {
            Status::Succeeded => Outcome::Succeeded(
                fields
                    .object("result")
                    .ok_or(RequestError::ResultNotObject)?
                    .clone(),
            ),
            Status::Failed => Outcome::Failed(Failure::parse(
                fields.object("error").ok_or(RequestError::ErrorNotObject)?,
            )?),
        };
        Ok(Self {
            request_id,
            outcome,
            warnings,
            debug,
            extra: fields.without(&Self::FIELDS),
        })
    }
}

impl Message for TerminalResult {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("result")));
        object.insert("request_id", self.request_id.to_value());
        object.insert("status", Value::from(self.outcome.status()));
        match &self.outcome {
            Outcome::Succeeded(result) => {
                object.insert("result", Value::Object(result.clone()));
            }
            Outcome::Failed(failure) => {
                object.insert(
                    "error",
                    Failure::error_value(&failure.code, failure.detail.text().clone()),
                );
            }
        }
        if !self.warnings.is_empty() {
            object.insert(
                "warnings",
                Value::Array(self.warnings.iter().map(Warning::to_value).collect()),
            );
        }
        if let Some(debug) = &self.debug {
            object.insert("debug", debug.to_value());
        }
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}
