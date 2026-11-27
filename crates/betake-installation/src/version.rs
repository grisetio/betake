use betake_protocol::JsonString;

use crate::python;
use crate::settings::ReleaseLine;

const INTEGER_DIGIT_LIMIT: usize = 4300;
const ESR_SUFFIX: &str = "esr";
const TAG_PREFIX: &str = "FIREFOX_";
const TAG_SUFFIX: &str = "_RELEASE";
const VERSION_SEPARATOR: char = '.';
const TAG_SEPARATOR: char = '_';

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    #[error(
        "{} is not a Firefox release version",
        python::repr(&JsonString::from(.text.as_str()))
    )]
    NotARelease { text: String },
    #[error(
        "Exceeds the limit ({INTEGER_DIGIT_LIMIT} digits) for integer string conversion: value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
    )]
    TooManyDigits { digits: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirefoxVersion(Vec<String>);

impl FirefoxVersion {
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let stripped = python::strip(text);
        let numbers = stripped.strip_suffix(ESR_SUFFIX).unwrap_or(stripped);
        let parts: Vec<&str> = numbers.split(VERSION_SEPARATOR).collect();
        if !parts.iter().all(|part| is_decimal(part)) {
            return Err(VersionError::NotARelease {
                text: text.to_owned(),
            });
        }
        let mut numbers = parts
            .into_iter()
            .map(number)
            .collect::<Result<Vec<_>, _>>()?;
        while numbers.len() > 1 && numbers.last().is_some_and(|last| last == "0") {
            numbers.pop();
        }
        Ok(Self(numbers))
    }

    pub fn numbers(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

pub(crate) fn tag_release(
    tag: &str,
) -> Result<Option<(FirefoxVersion, ReleaseLine)>, VersionError> {
    let Some(middle) = tag
        .strip_prefix(TAG_PREFIX)
        .and_then(|rest| rest.strip_suffix(TAG_SUFFIX))
    else {
        return Ok(None);
    };
    let (numbers, line) = match middle.strip_suffix(ESR_SUFFIX) {
        Some(numbers) => (numbers, ReleaseLine::Esr),
        None => (middle, ReleaseLine::Rapid),
    };
    if !numbers.split(TAG_SEPARATOR).all(is_decimal) {
        return Ok(None);
    }
    let dotted = numbers.replace(TAG_SEPARATOR, &VERSION_SEPARATOR.to_string());
    FirefoxVersion::parse(&dotted).map(|version| Some((version, line)))
}

fn is_decimal(part: &str) -> bool {
    !part.is_empty()
        && part
            .chars()
            .all(|character| python::decimal_digit(character).is_some())
}

fn number(part: &str) -> Result<String, VersionError> {
    let digits = part.chars().count();
    if digits > INTEGER_DIGIT_LIMIT {
        return Err(VersionError::TooManyDigits { digits });
    }
    let ascii: String = part
        .chars()
        .filter_map(python::decimal_digit)
        .filter_map(|digit| char::from_digit(digit, 10))
        .collect();
    let significant = ascii.trim_start_matches('0');
    Ok(if significant.is_empty() {
        "0".to_owned()
    } else {
        significant.to_owned()
    })
}
