use std::fmt;
use std::num::NonZeroU64;

use thiserror::Error;

use crate::error_code::ErrorCode;
use crate::hex;

pub const MAX_REQUEST_ID_BYTES: usize = 4_096;

const TAB_PREFIX: &str = "tab-";
const LAB_TAB_PREFIX: &str = "lab-";
const UUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId(String);

impl RequestId {
    pub fn new(value: &str) -> Result<Self, RequestIdError> {
        if value.is_empty() {
            Err(RequestIdError::Empty)
        } else if value.len() > MAX_REQUEST_ID_BYTES {
            Err(RequestIdError::TooLong)
        } else {
            Ok(Self(value.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RequestIdError {
    #[error("invalid_request: request_id must be a non-empty string")]
    Empty,
    #[error("invalid_request: request_id exceeds the {MAX_REQUEST_ID_BYTES}-byte UTF-8 limit")]
    TooLong,
}

impl RequestIdError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Empty | Self::TooLong => ErrorCode::ProtocolViolation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TabSpace {
    Browser,
    Lab,
}

impl TabSpace {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Browser => TAB_PREFIX,
            Self::Lab => LAB_TAB_PREFIX,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId {
    space: TabSpace,
    number: NonZeroU64,
}

impl TabId {
    pub const fn numbered(number: NonZeroU64) -> Self {
        Self::in_space(TabSpace::Browser, number)
    }

    pub const fn in_space(space: TabSpace, number: NonZeroU64) -> Self {
        Self { space, number }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [TabSpace::Browser, TabSpace::Lab]
            .into_iter()
            .find_map(|space| {
                let digits = text.strip_prefix(space.prefix())?;
                if digits.starts_with('0') || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
                    return None;
                }
                digits
                    .parse()
                    .ok()
                    .map(|number| Self::in_space(space, number))
            })
    }

    pub const fn number(self) -> NonZeroU64 {
        self.number
    }

    pub const fn space(self) -> TabSpace {
        self.space
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}{}", self.space.prefix(), self.number)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TraceId([u8; 16]);

impl TraceId {
    pub fn from_random(mut bytes: [u8; 16]) -> Self {
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self(bytes)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut groups = text.split('-');
        let mut digits = String::with_capacity(32);
        for length in UUID_GROUPS {
            let group = groups.next()?;
            if group.len() != length {
                return None;
            }
            digits.push_str(group);
        }
        if groups.next().is_some() {
            return None;
        }
        hex::parse_lower(&digits).map(Self)
    }
}

impl fmt::Display for TraceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut rest = self.0.as_slice();
        for (index, length) in UUID_GROUPS.into_iter().enumerate() {
            if index > 0 {
                formatter.write_str("-")?;
            }
            let (group, after) = rest.split_at(length / 2);
            hex::write_lower(formatter, group)?;
            rest = after;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactId([u8; 16]);

impl ArtifactId {
    pub const fn from_random(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn parse(text: &str) -> Option<Self> {
        hex::parse_lower(text).map(Self)
    }
}

impl fmt::Display for ArtifactId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        hex::write_lower(formatter, &self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrowserGeneration(u64);

impl BrowserGeneration {
    pub const INITIAL: Self = Self(0);

    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::{TabId, TabSpace};

    #[test]
    fn a_lab_tab_id_reads_back_in_its_own_space() {
        let number = NonZeroU64::MIN.saturating_add(2);
        let lab = TabId::in_space(TabSpace::Lab, number);
        assert_eq!("lab-3", lab.to_string());
        assert_eq!(Some(lab), TabId::parse("lab-3"));
        assert_eq!(Some(TabId::numbered(number)), TabId::parse("tab-3"));
        assert_ne!(TabId::parse("tab-3"), TabId::parse("lab-3"));
        assert_eq!(Some(TabSpace::Lab), TabId::parse("lab-3").map(TabId::space));
        for refused in ["lab-0", "lab-03", "lab-", "lab-3a", "lab3", "Lab-3"] {
            assert_eq!(None, TabId::parse(refused), "{refused}");
        }
    }
}
