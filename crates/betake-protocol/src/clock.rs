use crate::python;
use crate::request::{Request, RequestId};
use crate::value::{Integer, JsonString, NonEmptyText, Object, Value};
use crate::wire_enum::wire_enum;

pub const MAX_WALL_US: u64 = 253_402_300_799_999_999;

wire_enum! {
    pub enum ClockOperation {
        Read = "clock.read",
        Advance = "clock.advance",
        SetWall = "clock.set_wall",
    }
}

wire_enum! {
    pub enum ClockArgument {
        UntilWaitUs = "until_wait_us",
        Us = "us",
        WallUs = "wall_us",
    }
}

impl ClockArgument {
    pub const fn minimum(self) -> u64 {
        match self {
            Self::Us => 1,
            Self::UntilWaitUs | Self::WallUs => 0,
        }
    }

    fn microseconds(self, arguments: &Object) -> Result<u64, ClockError> {
        arguments
            .get(self.as_str())
            .and_then(|value| match value {
                Value::Integer(integer) => integer.as_str().parse::<u64>().ok(),
                Value::Null
                | Value::Bool(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_) => None,
            })
            .filter(|value| (self.minimum()..=MAX_WALL_US).contains(value))
            .ok_or(ClockError::OutOfRange(self))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Microseconds(u64);

impl Microseconds {
    pub const fn new(value: u64) -> Option<Self> {
        if value <= MAX_WALL_US {
            Some(Self(value))
        } else {
            None
        }
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockStep(Microseconds);

impl ClockStep {
    pub const fn new(value: u64) -> Option<Self> {
        match Microseconds::new(value) {
            Some(microseconds) if value > 0 => Some(Self(microseconds)),
            Some(_) | None => None,
        }
    }

    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClockError {
    #[error("operation {} is not a clock operation", python::repr(.0))]
    NotClockOperation(JsonString),
    #[error("unknown clock arguments: {}", joined(.0))]
    UnknownArguments(Vec<JsonString>),
    #[error("{0} must be an integer from {min} to {MAX_WALL_US}", min = .0.minimum())]
    OutOfRange(ClockArgument),
    #[error("a clock reading needs integer monotonic_us, wall_us and waits_us")]
    MalformedReading,
}

fn joined(names: &[JsonString]) -> String {
    names
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClockCommand {
    Read { until_wait_us: Option<Microseconds> },
    Advance { us: ClockStep },
    SetWall { wall_us: Microseconds },
}

impl ClockCommand {
    pub fn parse(request: &Request) -> Result<Self, ClockError> {
        let operation = request.operation.text();
        let arguments = &request.arguments;
        match ClockOperation::from_json(operation) {
            None => Err(ClockError::NotClockOperation(operation.clone())),
            Some(ClockOperation::Read) => {
                only(arguments, ClockArgument::UntilWaitUs)?;
                let until_wait_us = match arguments.get(ClockArgument::UntilWaitUs.as_str()) {
                    None => None,
                    Some(_) => Some(Microseconds(
                        ClockArgument::UntilWaitUs.microseconds(arguments)?,
                    )),
                };
                Ok(Self::Read { until_wait_us })
            }
            Some(ClockOperation::Advance) => {
                only(arguments, ClockArgument::Us)?;
                let us = ClockArgument::Us.microseconds(arguments)?;
                Ok(Self::Advance {
                    us: ClockStep(Microseconds(us)),
                })
            }
            Some(ClockOperation::SetWall) => {
                only(arguments, ClockArgument::WallUs)?;
                let wall_us = ClockArgument::WallUs.microseconds(arguments)?;
                Ok(Self::SetWall {
                    wall_us: Microseconds(wall_us),
                })
            }
        }
    }

    pub const fn operation(&self) -> ClockOperation {
        match self {
            Self::Read { .. } => ClockOperation::Read,
            Self::Advance { .. } => ClockOperation::Advance,
            Self::SetWall { .. } => ClockOperation::SetWall,
        }
    }

    pub fn to_request(&self, request_id: RequestId) -> Request {
        let mut arguments = Object::new();
        let argument = match *self {
            Self::Read {
                until_wait_us: None,
            } => None,
            Self::Read {
                until_wait_us: Some(until),
            } => Some((ClockArgument::UntilWaitUs, until.get())),
            Self::Advance { us } => Some((ClockArgument::Us, us.get())),
            Self::SetWall { wall_us } => Some((ClockArgument::WallUs, wall_us.get())),
        };
        if let Some((name, value)) = argument {
            arguments.insert(
                name.as_str(),
                Value::Integer(Integer::from_literal(false, &value.to_string())),
            );
        }
        Request {
            request_id,
            operation: NonEmptyText::wire(self.operation().as_str()),
            arguments,
            debug: false,
            extra: Object::new(),
        }
    }
}

fn only(arguments: &Object, allowed: ClockArgument) -> Result<(), ClockError> {
    let mut unknown: Vec<JsonString> = arguments
        .iter()
        .map(|(name, _)| name)
        .filter(|name| !name.is(allowed.as_str()))
        .cloned()
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_by(|left, right| left.code_points().cmp(right.code_points()));
    Err(ClockError::UnknownArguments(unknown))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClockReading {
    pub monotonic_us: Integer,
    pub wall_us: Integer,
    pub waits_us: Vec<Integer>,
}

impl ClockReading {
    pub fn parse(result: &Object) -> Result<Self, ClockError> {
        let waits_us = match result.get("waits_us") {
            Some(Value::Array(waits)) => waits
                .iter()
                .map(|wait| match wait {
                    Value::Integer(wait) => Some(wait.clone()),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Float(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_) => None,
                })
                .collect::<Option<Vec<_>>>(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Object(_),
            )
            | None => None,
        };
        match (
            result.integer("monotonic_us"),
            result.integer("wall_us"),
            waits_us,
        ) {
            (Some(monotonic_us), Some(wall_us), Some(waits_us)) => Ok(Self {
                monotonic_us: monotonic_us.clone(),
                wall_us: wall_us.clone(),
                waits_us,
            }),
            (Some(_) | None, Some(_) | None, Some(_) | None) => Err(ClockError::MalformedReading),
        }
    }

    pub fn to_result(&self) -> Object {
        let mut result = Object::new();
        result.insert("monotonic_us", Value::Integer(self.monotonic_us.clone()));
        result.insert("wall_us", Value::Integer(self.wall_us.clone()));
        result.insert(
            "waits_us",
            Value::Array(self.waits_us.iter().cloned().map(Value::Integer).collect()),
        );
        result
    }
}
