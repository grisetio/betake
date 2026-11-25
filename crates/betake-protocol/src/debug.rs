use std::fmt;

use crate::codes::StableErrorCode;
use crate::python;
use crate::value::{JsonString, Object, Value};
use crate::wire_enum::wire_enum;

pub const MAX_DEBUG_EVENTS: usize = 64;
const UUID_HEX_DIGITS: usize = 32;
const UUID_HYPHENS: [usize; 4] = [8, 13, 18, 23];
const UUID_TEXT_LENGTH: usize = 36;

wire_enum! {
    pub enum DiagnosticStage {
        SnapshotCapture = "snapshot_capture",
        Parsing = "parsing",
        FrameResolution = "frame_resolution",
        ElementRefResolution = "element_ref_resolution",
        Transport = "transport",
        RequestOutputBounding = "request_output_bounding",
        BrowserRecovery = "browser_recovery",
        Navigation = "navigation",
        TargetValidation = "target_validation",
        Deadline = "deadline",
    }
}

wire_enum! {
    pub enum SanitizedCause {
        InvalidLineShape = "invalid_line_shape",
        InvalidStringEscape = "invalid_string_escape",
        OrphanIndentation = "orphan_indentation",
        MissingFrameRef = "missing_frame_ref",
        UnresolvedFrame = "unresolved_frame",
        UnresolvedTarget = "unresolved_target",
        EngineTransportFailure = "engine_transport_failure",
        EnginePageFailure = "engine_page_failure",
        NavigationFailure = "navigation_failure",
        InvalidTarget = "invalid_target",
        DeadlineExpired = "deadline_expired",
        OutputLimitExceeded = "output_limit_exceeded",
        RecoveryFailure = "recovery_failure",
    }
}

wire_enum! {
    pub enum DebugEventType {
        Request = "request",
        Diagnostic = "diagnostic",
        Recovery = "recovery",
    }
}

wire_enum! {
    pub enum DebugPhase {
        Accepted = "accepted",
        Queued = "queued",
        ExecutionStarted = "execution_started",
        Terminal = "terminal",
        Started = "started",
        Succeeded = "succeeded",
        Failed = "failed",
    }
}

wire_enum! {
    pub enum DebugOutcome {
        Succeeded = "succeeded",
        Failed = "failed",
        Rejected = "rejected",
        Unknown = "unknown",
    }
}

wire_enum! {
    pub enum RequestPhase {
        Accepted = "accepted",
        Queued = "queued",
        ExecutionStarted = "execution_started",
    }
}

wire_enum! {
    pub enum RecoveryPhase {
        Started = "started",
        Succeeded = "succeeded",
        Failed = "failed",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalOutcome {
    Succeeded,
    Failed(Option<StableErrorCode>),
    Rejected(Option<StableErrorCode>),
    Unknown(Option<StableErrorCode>),
}

impl TerminalOutcome {
    pub fn outcome(self) -> DebugOutcome {
        match self {
            Self::Succeeded => DebugOutcome::Succeeded,
            Self::Failed(_) => DebugOutcome::Failed,
            Self::Rejected(_) => DebugOutcome::Rejected,
            Self::Unknown(_) => DebugOutcome::Unknown,
        }
    }

    pub fn error_code(self) -> Option<StableErrorCode> {
        match self {
            Self::Succeeded => None,
            Self::Failed(code) | Self::Rejected(code) | Self::Unknown(code) => code,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugEvent {
    Request(RequestPhase),
    Terminal(TerminalOutcome),
    Diagnostic {
        stage: DiagnosticStage,
        cause: SanitizedCause,
    },
    Recovery(RecoveryPhase),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DebugTraceError {
    #[error("debug must be an object")]
    NotObject,
    #[error("debug trace ID must be a string")]
    TraceIdNotString,
    #[error("debug events must be an array")]
    EventsNotArray,
    #[error("debug truncation marker must be a boolean")]
    TruncatedNotBoolean,
    #[error("debug event must be an object")]
    EventNotObject,
    #[error("debug event contains an undeclared value")]
    UndeclaredValue,
    #[error("debug error code must be a string")]
    ErrorCodeNotString,
    #[error("request debug event has invalid fields")]
    RequestFields,
    #[error("terminal debug event requires an outcome")]
    TerminalWithoutOutcome,
    #[error("successful debug event cannot carry an error")]
    SuccessWithError,
    #[error("only terminal debug events carry outcomes")]
    OutcomeBeforeTerminal,
    #[error("diagnostic debug event has invalid fields")]
    DiagnosticFields,
    #[error("recovery debug event has invalid fields")]
    RecoveryFields,
    #[error("debug error code must be stable")]
    UnstableErrorCode,
    #[error("debug trace ID must be a UUID")]
    TraceIdNotUuid,
    #[error("debug trace ID must use canonical UUID syntax")]
    TraceIdNotCanonical,
    #[error("debug trace exceeds {MAX_DEBUG_EVENTS} events")]
    TooManyEvents,
}

fn declared<T>(
    event: &Object,
    key: &str,
    lookup: fn(&JsonString) -> Option<T>,
) -> Result<Option<T>, DebugTraceError> {
    match event.present(key) {
        None => Ok(None),
        Some(Value::String(text)) => lookup(text)
            .map(Some)
            .ok_or(DebugTraceError::UndeclaredValue),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        ) => Err(DebugTraceError::UndeclaredValue),
    }
}

impl DebugEvent {
    pub fn parse(value: &Value) -> Result<Self, DebugTraceError> {
        let Value::Object(event) = value else {
            return Err(DebugTraceError::EventNotObject);
        };
        let kind = declared(event, "type", DebugEventType::from_json)?
            .ok_or(DebugTraceError::UndeclaredValue)?;
        let phase = declared(event, "phase", DebugPhase::from_json)?;
        let outcome = declared(event, "outcome", DebugOutcome::from_json)?;
        let stage = declared(event, "stage", DiagnosticStage::from_json)?;
        let cause = declared(event, "cause", SanitizedCause::from_json)?;
        let error_code = match event.present("error_code") {
            None => None,
            Some(Value::String(text)) => Some(text),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(DebugTraceError::ErrorCodeNotString),
        };
        let parsed = Self::assemble(kind, phase, outcome, error_code.is_some(), stage, cause)?;
        let stable = error_code
            .map(|text| StableErrorCode::from_json(text).ok_or(DebugTraceError::UnstableErrorCode))
            .transpose()?;
        Ok(match parsed {
            Self::Terminal(TerminalOutcome::Failed(_)) => {
                Self::Terminal(TerminalOutcome::Failed(stable))
            }
            Self::Terminal(TerminalOutcome::Rejected(_)) => {
                Self::Terminal(TerminalOutcome::Rejected(stable))
            }
            Self::Terminal(TerminalOutcome::Unknown(_)) => {
                Self::Terminal(TerminalOutcome::Unknown(stable))
            }
            event @ (Self::Request(_)
            | Self::Terminal(TerminalOutcome::Succeeded)
            | Self::Diagnostic { .. }
            | Self::Recovery(_)) => event,
        })
    }

    fn assemble(
        kind: DebugEventType,
        phase: Option<DebugPhase>,
        outcome: Option<DebugOutcome>,
        has_error_code: bool,
        stage: Option<DiagnosticStage>,
        cause: Option<SanitizedCause>,
    ) -> Result<Self, DebugTraceError> {
        let located = stage.is_some() || cause.is_some();
        match kind {
            DebugEventType::Request => {
                let request_phase = phase.and_then(|phase| RequestPhase::from_wire(phase.as_str()));
                match (phase, request_phase) {
                    _ if located => Err(DebugTraceError::RequestFields),
                    (Some(DebugPhase::Terminal), _) => match outcome {
                        None => Err(DebugTraceError::TerminalWithoutOutcome),
                        Some(DebugOutcome::Succeeded) if has_error_code => {
                            Err(DebugTraceError::SuccessWithError)
                        }
                        Some(DebugOutcome::Succeeded) => {
                            Ok(Self::Terminal(TerminalOutcome::Succeeded))
                        }
                        Some(DebugOutcome::Failed) => {
                            Ok(Self::Terminal(TerminalOutcome::Failed(None)))
                        }
                        Some(DebugOutcome::Rejected) => {
                            Ok(Self::Terminal(TerminalOutcome::Rejected(None)))
                        }
                        Some(DebugOutcome::Unknown) => {
                            Ok(Self::Terminal(TerminalOutcome::Unknown(None)))
                        }
                    },
                    (_, Some(_)) if outcome.is_some() || has_error_code => {
                        Err(DebugTraceError::OutcomeBeforeTerminal)
                    }
                    (_, Some(phase)) => Ok(Self::Request(phase)),
                    (_, None) => Err(DebugTraceError::RequestFields),
                }
            }
            DebugEventType::Diagnostic => match (stage, cause) {
                (Some(stage), Some(cause))
                    if phase.is_none() && outcome.is_none() && !has_error_code =>
                {
                    Ok(Self::Diagnostic { stage, cause })
                }
                (Some(_) | None, Some(_) | None) => Err(DebugTraceError::DiagnosticFields),
            },
            DebugEventType::Recovery => {
                match phase.and_then(|phase| RecoveryPhase::from_wire(phase.as_str())) {
                    Some(phase) if outcome.is_none() && !has_error_code && !located => {
                        Ok(Self::Recovery(phase))
                    }
                    Some(_) | None => Err(DebugTraceError::RecoveryFields),
                }
            }
        }
    }

    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        match self {
            Self::Request(phase) => {
                object.insert("type", Value::from(DebugEventType::Request));
                object.insert("phase", Value::from(*phase));
            }
            Self::Terminal(terminal) => {
                object.insert("type", Value::from(DebugEventType::Request));
                object.insert("phase", Value::from(DebugPhase::Terminal));
                object.insert("outcome", Value::from(terminal.outcome()));
                if let Some(code) = terminal.error_code() {
                    object.insert("error_code", Value::from(code));
                }
            }
            Self::Diagnostic { stage, cause } => {
                object.insert("type", Value::from(DebugEventType::Diagnostic));
                object.insert("stage", Value::from(*stage));
                object.insert("cause", Value::from(*cause));
            }
            Self::Recovery(phase) => {
                object.insert("type", Value::from(DebugEventType::Recovery));
                object.insert("phase", Value::from(*phase));
            }
        }
        Value::Object(object)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraceId(String);

impl TraceId {
    pub fn new(text: &JsonString) -> Result<Self, DebugTraceError> {
        match text.to_utf8() {
            Some(canonical) if is_canonical_uuid(&canonical) => Ok(Self(canonical)),
            Some(_) | None if python_uuid_parses(text) => Err(DebugTraceError::TraceIdNotCanonical),
            Some(_) | None => Err(DebugTraceError::TraceIdNotUuid),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TraceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn is_canonical_uuid(text: &str) -> bool {
    text.len() == UUID_TEXT_LENGTH
        && text.bytes().enumerate().all(|(index, byte)| {
            if UUID_HYPHENS.contains(&index) {
                byte == b'-'
            } else {
                matches!(byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

fn python_uuid_parses(text: &JsonString) -> bool {
    let points: Vec<u32> = text.code_points().collect();
    let without_prefixes = remove_all(&remove_all(&points, "urn:"), "uuid:");
    let braces = [u32::from('{'), u32::from('}')];
    let start = without_prefixes
        .iter()
        .position(|point| !braces.contains(point))
        .unwrap_or(without_prefixes.len());
    let end = without_prefixes
        .iter()
        .rposition(|point| !braces.contains(point))
        .map_or(start, |index| index + 1);
    let hex: Vec<u32> = without_prefixes
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|point| *point != u32::from('-'))
        .collect();
    hex.len() == UUID_HEX_DIGITS && python_hex_int_parses(&hex)
}

fn remove_all(points: &[u32], needle: &str) -> Vec<u32> {
    let needle: Vec<u32> = needle.chars().map(u32::from).collect();
    let mut out = Vec::with_capacity(points.len());
    let mut index = 0;
    while index < points.len() {
        if points.get(index..index + needle.len()) == Some(needle.as_slice()) {
            index += needle.len();
        } else {
            out.extend(points.get(index).copied());
            index += 1;
        }
    }
    out
}

fn python_hex_int_parses(points: &[u32]) -> bool {
    let ascii: Option<Vec<u8>> = points
        .iter()
        .map(|&point| {
            if let Ok(byte @ 0..=0x7e) = u8::try_from(point) {
                Some(byte)
            } else if python::is_space(point) {
                Some(b' ')
            } else {
                python::decimal_value(point)
                    .and_then(|digit| u8::try_from(digit).ok())
                    .map(|digit| b'0' + digit)
            }
        })
        .collect();
    let Some(ascii) = ascii else {
        return false;
    };
    let is_space = |byte: &u8| matches!(byte, b' ' | b'\t'..=b'\r');
    let start = ascii
        .iter()
        .position(|byte| !is_space(byte))
        .unwrap_or(ascii.len());
    let end = ascii
        .iter()
        .rposition(|byte| !is_space(byte))
        .map_or(start, |index| index + 1);
    let text = ascii.get(start..end).unwrap_or_default();
    let text = text
        .strip_prefix(b"+")
        .or_else(|| text.strip_prefix(b"-"))
        .unwrap_or(text);
    let text = text
        .strip_prefix(b"0x")
        .or_else(|| text.strip_prefix(b"0X"))
        .map_or(text, |rest| rest.strip_prefix(b"_").unwrap_or(rest));
    !text.is_empty()
        && text
            .split(|byte| *byte == b'_')
            .all(|group| !group.is_empty() && group.iter().all(u8::is_ascii_hexdigit))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DebugEvents(Vec<DebugEvent>);

impl DebugEvents {
    pub fn new(events: Vec<DebugEvent>) -> Result<Self, DebugTraceError> {
        if events.len() > MAX_DEBUG_EVENTS {
            Err(DebugTraceError::TooManyEvents)
        } else {
            Ok(Self(events))
        }
    }

    pub fn as_slice(&self) -> &[DebugEvent] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DebugTrace {
    pub trace_id: TraceId,
    pub events: DebugEvents,
    pub truncated: bool,
}

impl DebugTrace {
    pub fn parse(value: &Value) -> Result<Self, DebugTraceError> {
        let Value::Object(trace) = value else {
            return Err(DebugTraceError::NotObject);
        };
        let trace_id = trace
            .string("trace_id")
            .ok_or(DebugTraceError::TraceIdNotString)?;
        let Some(Value::Array(events)) = trace.get("events") else {
            return Err(DebugTraceError::EventsNotArray);
        };
        let truncated = match trace.get("truncated") {
            None => false,
            Some(Value::Bool(truncated)) => *truncated,
            Some(
                Value::Null
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(DebugTraceError::TruncatedNotBoolean),
        };
        let events = events
            .iter()
            .map(DebugEvent::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            trace_id: TraceId::new(trace_id)?,
            events: DebugEvents::new(events)?,
            truncated,
        })
    }

    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert(
            "trace_id",
            Value::String(JsonString::from(self.trace_id.as_str())),
        );
        object.insert(
            "events",
            Value::Array(
                self.events
                    .as_slice()
                    .iter()
                    .map(DebugEvent::to_value)
                    .collect(),
            ),
        );
        if self.truncated {
            object.insert("truncated", Value::Bool(true));
        }
        Value::Object(object)
    }
}
