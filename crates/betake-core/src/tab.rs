use std::fmt;
use std::num::NonZeroUsize;

use thiserror::Error;

use crate::error_code::ErrorCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabKind {
    SignedIn,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabLimit(NonZeroUsize);

impl TabLimit {
    pub const WORKSPACE: Self = Self(NonZeroUsize::MIN.saturating_add(7));

    pub const fn new(limit: NonZeroUsize) -> Self {
        Self(limit)
    }

    pub const fn get(self) -> usize {
        self.0.get()
    }

    pub const fn admits(self, owned: usize) -> bool {
        owned < self.0.get()
    }
}

impl fmt::Display for TabLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TabError {
    #[error("tab was not found")]
    NotFound,
    #[error("session already owns the maximum of {limit} tabs")]
    LimitReached { limit: TabLimit },
    #[error("browser context changed before page creation")]
    ContextChanged,
}

impl TabError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound => ErrorCode::NotFound,
            Self::LimitReached { .. } => ErrorCode::TabLimitReached,
            Self::ContextChanged => ErrorCode::BrowserStateChanged,
        }
    }
}
