use std::cmp::Ordering;
use std::fmt;

use crate::pyjson::INTEGER_DIGIT_LIMIT;
use crate::pytext::{compare_decimal, decimal_digits, is_digit_text, strip};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleaseLine {
    Rapid,
    Esr,
}

pub const RELEASE_LINE_ENV: &str = "BETAKE_FIREFOX_RELEASE_LINE";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{RELEASE_LINE_ENV} must be one of rapid, esr")]
pub struct UnknownReleaseLine;

impl ReleaseLine {
    pub const ALL: [Self; 2] = [Self::Rapid, Self::Esr];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rapid => "rapid",
            Self::Esr => "esr",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|line| line.as_str() == text)
    }

    pub fn from_environment(value: Option<&str>) -> Result<Self, UnknownReleaseLine> {
        match value {
            None | Some("") => Ok(Self::Rapid),
            Some(text) => Self::parse(text).ok_or(UnknownReleaseLine),
        }
    }

    #[cfg(feature = "fetch")]
    pub(crate) fn product(self) -> &'static str {
        match self {
            Self::Rapid => "Firefox",
            Self::Esr => "Firefox ESR",
        }
    }
}

impl fmt::Display for ReleaseLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Number(String);

impl Number {
    fn is_zero(&self) -> bool {
        self.0 == "0"
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_decimal(&self.0, &other.0)
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FirefoxVersion(Vec<Number>);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a Firefox release version")]
pub struct NotAVersion(String);

impl FirefoxVersion {
    pub fn parse(text: &str) -> Result<Self, NotAVersion> {
        let refused = || NotAVersion(text.to_owned());
        let stripped = strip(text);
        let numbers = stripped.strip_suffix("esr").unwrap_or(stripped);
        let mut parsed = numbers
            .split('.')
            .map(|part| {
                if is_digit_text(part) && part.chars().count() <= INTEGER_DIGIT_LIMIT {
                    decimal_digits(part).map(Number)
                } else {
                    None
                }
            })
            .collect::<Option<Vec<Number>>>()
            .ok_or_else(refused)?;
        while parsed.len() > 1 && parsed.last().is_some_and(Number::is_zero) {
            parsed.pop();
        }
        Ok(Self(parsed))
    }

    pub fn major(&self) -> Option<u64> {
        self.0.first().and_then(|number| number.0.parse().ok())
    }

    pub fn is_major_release(&self) -> bool {
        self.0.len() == 1
    }

    pub(crate) fn same_major(&self, other: &Self) -> bool {
        self.0.first() == other.0.first()
    }

    pub(crate) fn major_after(&self, other: &Self) -> bool {
        match (self.0.first(), other.0.first()) {
            (Some(mine), Some(theirs)) => mine > theirs,
            (Some(_) | None, None) | (None, Some(_)) => false,
        }
    }
}

impl fmt::Display for FirefoxVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let texts: Vec<&str> = self.0.iter().map(|number| number.0.as_str()).collect();
        if let [only] = texts.as_slice() {
            write!(formatter, "{only}.0")
        } else {
            formatter.write_str(&texts.join("."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FirefoxVersion, ReleaseLine};

    fn shown(text: &str) -> String {
        FirefoxVersion::parse(text).unwrap().to_string()
    }

    #[test]
    fn versions_drop_trailing_zeros_and_esr() {
        assert_eq!("159.0", shown("159.0.0"));
        assert_eq!("115.44", shown("115.44.0esr"));
        assert_eq!("0.0", shown("0.0"));
        assert_eq!("1.2", shown("01.002"));
        assert!(FirefoxVersion::parse("160.0b3").is_err());
        assert!(FirefoxVersion::parse("").is_err());
        assert!(FirefoxVersion::parse("esr").is_err());
    }

    #[test]
    fn versions_order_by_number() {
        let older = FirefoxVersion::parse("99.0").unwrap();
        let newer = FirefoxVersion::parse("100").unwrap();
        assert!(older < newer);
        assert!(FirefoxVersion::parse("158").unwrap() < FirefoxVersion::parse("158.0.1").unwrap());
    }

    #[test]
    fn versions_name_their_major() {
        let major = FirefoxVersion::parse("152.0").unwrap();
        let dot = FirefoxVersion::parse("152.0.1").unwrap();
        assert_eq!(Some(152), major.major());
        assert!(major.is_major_release());
        assert!(!dot.is_major_release());
    }

    #[test]
    fn the_line_comes_from_the_environment() {
        assert_eq!(Ok(ReleaseLine::Rapid), ReleaseLine::from_environment(None));
        assert_eq!(
            Ok(ReleaseLine::Rapid),
            ReleaseLine::from_environment(Some(""))
        );
        assert_eq!(
            Ok(ReleaseLine::Esr),
            ReleaseLine::from_environment(Some("esr"))
        );
        assert!(ReleaseLine::from_environment(Some("ESR")).is_err());
    }
}
