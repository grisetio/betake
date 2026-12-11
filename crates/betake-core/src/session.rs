use std::fmt;

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::error_code::ErrorCode;
use crate::{hex, python_text};

pub const MAX_SESSION_BYTES: usize = 256;

const PREFIX: &str = "session-";
const DEFAULT_NAME: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionValue(String);

impl SessionValue {
    pub fn new(value: &str) -> Result<Self, SessionError> {
        if value.is_empty() {
            Err(SessionError::Empty)
        } else if value.len() > MAX_SESSION_BYTES {
            Err(SessionError::TooLong)
        } else if !value.chars().all(python_text::is_printable) {
            Err(SessionError::NotPrintable)
        } else {
            Ok(Self(value.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SessionError {
    #[error("session must not be empty")]
    Empty,
    #[error("session exceeds {MAX_SESSION_BYTES} UTF-8 bytes")]
    TooLong,
    #[error("session must contain only printable characters")]
    NotPrintable,
}

impl SessionError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Empty | Self::TooLong | Self::NotPrintable => ErrorCode::InvalidSession,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Workspace {
    Default,
    Derived([u8; 16]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(Workspace);

impl SessionId {
    pub const DEFAULT: Self = Self(Workspace::Default);

    pub fn for_session(value: Option<&SessionValue>) -> Self {
        let Some(value) = value else {
            return Self::DEFAULT;
        };
        let digest = Sha256::digest(value.as_str().as_bytes());
        let mut prefix = [0; 16];
        prefix.copy_from_slice(&digest[..16]);
        Self(Workspace::Derived(prefix))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let name = text.strip_prefix(PREFIX)?;
        if name == DEFAULT_NAME {
            Some(Self::DEFAULT)
        } else {
            hex::parse_lower(name).map(|digest| Self(Workspace::Derived(digest)))
        }
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(PREFIX)?;
        match &self.0 {
            Workspace::Default => formatter.write_str(DEFAULT_NAME),
            Workspace::Derived(digest) => hex::write_lower(formatter, digest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_thread_ids_are_session_values_with_their_own_workspace() {
        let threads = [
            "f3dd9ece-5186-45f3-b5ac-bbce00a983cf",
            "thread:delegated-task:f3dd9ece-5186-45f3-b5ac-bbce00a983cf",
        ];
        let ids: Vec<SessionId> = threads
            .iter()
            .map(|thread| SessionId::for_session(Some(&SessionValue::new(thread).unwrap())))
            .collect();
        assert_ne!(ids[0], ids[1]);
        for id in ids {
            assert_ne!(SessionId::DEFAULT, id);
            assert_eq!(Some(id), SessionId::parse(&id.to_string()));
        }
    }
}
