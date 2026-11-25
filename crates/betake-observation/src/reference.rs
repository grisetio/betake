use std::fmt;
use std::num::NonZeroU64;

use crate::error::ObservationError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ref(NonZeroU64);

impl Ref {
    pub fn parse(text: &str) -> Result<Self, ObservationError> {
        text.strip_prefix("@e")
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
            .filter(|digits| !digits.starts_with('0'))
            .and_then(|digits| digits.parse().ok())
            .map(Self)
            .ok_or(ObservationError::RefNotFound)
    }

    pub fn number(self) -> NonZeroU64 {
        self.0
    }

    pub(crate) fn snapshot_label(self) -> String {
        format!("ref=e{}", self.0)
    }
}

impl fmt::Display for Ref {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "@e{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefNumbers {
    next: NonZeroU64,
}

impl Default for RefNumbers {
    fn default() -> Self {
        Self {
            next: NonZeroU64::MIN,
        }
    }
}

impl RefNumbers {
    pub fn next_number(&self) -> NonZeroU64 {
        self.next
    }

    pub(crate) fn reserve(&mut self) -> Ref {
        let reserved = Ref(self.next);
        self.next = self.next.saturating_add(1);
        reserved
    }
}
