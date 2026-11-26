use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;

use crate::codes::{ErrorCode, StableErrorCode};
use crate::python;
use crate::value::{Integer, JsonString, Value};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Natural {
    Word(u64),
    Wide(Box<str>),
}

impl Natural {
    fn parse(integer: &Integer) -> Option<Self> {
        let digits = integer.as_str();
        if digits.starts_with('-') {
            return None;
        }
        Some(
            digits
                .parse()
                .map_or_else(|_| Self::Wide(digits.into()), Self::Word),
        )
    }

    fn is_zero(&self) -> bool {
        matches!(self, Self::Word(0))
    }

    fn to_value(&self) -> Value {
        Value::Integer(Integer::from_literal(false, &self.to_string()))
    }
}

impl Ord for Natural {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Word(left), Self::Word(right)) => left.cmp(right),
            (Self::Word(_), Self::Wide(_)) => Ordering::Less,
            (Self::Wide(_), Self::Word(_)) => Ordering::Greater,
            (Self::Wide(left), Self::Wide(right)) => {
                left.len().cmp(&right.len()).then_with(|| left.cmp(right))
            }
        }
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Natural {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Word(value) => value.fmt(formatter),
            Self::Wide(digits) => formatter.write_str(digits),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Major(Natural);

impl Major {
    pub const ONE: Self = Self(Natural::Word(1));

    pub const fn new(value: u64) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(Natural::Word(value)))
        }
    }

    pub fn parse(integer: &Integer) -> Option<Self> {
        Natural::parse(integer)
            .filter(|natural| !natural.is_zero())
            .map(Self)
    }

    pub(crate) fn to_value(&self) -> Value {
        self.0.to_value()
    }
}

impl fmt::Display for Major {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Minor(Natural);

impl Minor {
    pub const fn new(value: u64) -> Self {
        Self(Natural::Word(value))
    }

    pub fn parse(integer: &Integer) -> Option<Self> {
        Natural::parse(integer).map(Self)
    }

    pub(crate) fn to_value(&self) -> Value {
        self.0.to_value()
    }
}

impl fmt::Display for Minor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProtocolVersion {
    pub major: Major,
    pub minor: Minor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolRange {
    pub major: Major,
    pub minors: BTreeSet<Minor>,
}

impl ProtocolRange {
    pub fn supported() -> Self {
        Self {
            major: Major::ONE,
            minors: BTreeSet::from([Minor::new(0)]),
        }
    }

    pub fn supports(&self, version: &ProtocolVersion) -> bool {
        version.major == self.major && self.minors.contains(&version.minor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NegotiationError {
    #[error("client supports protocol major {client}, broker supports major {broker}")]
    MajorMismatch { client: Major, broker: Major },
    #[error(
        "no common protocol minor: client {}, broker {}",
        python::int_list(client),
        python::int_list(broker)
    )]
    NoCommonMinor {
        client: BTreeSet<Minor>,
        broker: BTreeSet<Minor>,
    },
}

impl NegotiationError {
    pub fn code(&self) -> StableErrorCode {
        match self {
            Self::MajorMismatch { .. } | Self::NoCommonMinor { .. } => {
                StableErrorCode::IncompatibleProtocol
            }
        }
    }
}

pub fn negotiate(
    client: &ProtocolRange,
    broker: &ProtocolRange,
) -> Result<ProtocolVersion, NegotiationError> {
    if client.major != broker.major {
        return Err(NegotiationError::MajorMismatch {
            client: client.major.clone(),
            broker: broker.major.clone(),
        });
    }
    client
        .minors
        .intersection(&broker.minors)
        .max()
        .map(|minor| ProtocolVersion {
            major: client.major.clone(),
            minor: minor.clone(),
        })
        .ok_or_else(|| NegotiationError::NoCommonMinor {
            client: client.minors.clone(),
            broker: broker.minors.clone(),
        })
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OperationError {
    #[error(
        "operation {} does not exist in protocol 1.{negotiated}",
        python::repr(operation)
    )]
    Unknown {
        operation: JsonString,
        negotiated: Minor,
    },
    #[error(
        "operation {} requires protocol 1.{introduced}, negotiated 1.{negotiated}",
        python::repr(operation)
    )]
    Newer {
        operation: JsonString,
        introduced: Minor,
        negotiated: Minor,
    },
}

impl OperationError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unknown { .. } | Self::Newer { .. } => {
                ErrorCode::Stable(StableErrorCode::UnsupportedOperation)
            }
        }
    }
}

pub fn ensure_operation_available(
    operation: &JsonString,
    negotiated: &Minor,
    introduced: impl FnOnce(&JsonString) -> Option<Minor>,
) -> Result<(), OperationError> {
    match introduced(operation) {
        None => Err(OperationError::Unknown {
            operation: operation.clone(),
            negotiated: negotiated.clone(),
        }),
        Some(introduced) if introduced > *negotiated => Err(OperationError::Newer {
            operation: operation.clone(),
            introduced,
            negotiated: negotiated.clone(),
        }),
        Some(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Major, Minor, Natural};
    use crate::value::Integer;

    #[test]
    fn wide_naturals_order_after_every_word() {
        let wide = Natural::parse(&Integer::from_literal(false, "18446744073709551616")).unwrap();
        let wider = Natural::parse(&Integer::from_literal(false, "99999999999999999999")).unwrap();
        assert!(Natural::Word(u64::MAX) < wide);
        assert!(wide < wider);
        assert_eq!("18446744073709551616", wide.to_string());
    }

    #[test]
    fn a_major_is_positive_and_a_minor_is_not_negative() {
        assert_eq!(None, Major::parse(&Integer::from(0_u64)));
        assert_eq!(None, Minor::parse(&Integer::from(-1_i64)));
        assert_eq!(Some(Minor::new(0)), Minor::parse(&Integer::from(0_u64)));
    }
}
