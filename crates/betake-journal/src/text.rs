use std::fmt;

use crate::error::Invalid;
use crate::lists::{
    DECIMAL_DIGITS, ERROR_CODES, FLAG_NAMES, LAB_OPERATIONS, OPERATIONS, PYTHON_WHITESPACE,
    RECOVERY_TAGS, RULE_NAMES,
};
use crate::vocabulary::listed;

pub const MAX_SITE_LENGTH: usize = 253;
pub const UNKNOWN_LAUNCH_CONFIG: &str = "unknown";
pub const UNRECOGNIZED_OPERATION: &str = "<unrecognized>";
pub const RETIRED_OPERATIONS: &[&str] = &[
    "admin.workspace.close",
    "admin.workspace.create",
    "admin.workspace.list",
    "admin.workspace.rotate",
    "page.login",
];
const SHORT_DIGEST_LENGTH: usize = 16;

pub(crate) fn is_python_space(character: char) -> bool {
    PYTHON_WHITESPACE.contains(&u32::from(character))
}

pub(crate) fn python_digit(character: char) -> Option<u32> {
    let code = u32::from(character);
    DECIMAL_DIGITS
        .iter()
        .find(|(first, last)| (*first..=*last).contains(&code))
        .map(|(first, _)| (code - first) % 10)
}

pub(crate) fn is_short_digest(text: &str) -> bool {
    text.len() == SHORT_DIGEST_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

macro_rules! listed_text {
    ($name:ident, [$($list:expr),+], $invalid:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(&'static str);

        impl $name {
            pub fn new(text: &str) -> Result<$name, Invalid> {
                None$(.or_else(|| listed($list, text)))+
                    .map($name)
                    .ok_or($invalid)
            }

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                self.0
            }
        }
    };
}

listed_text!(Operation, [OPERATIONS, LAB_OPERATIONS], Invalid::Operation);

impl Operation {
    pub(crate) fn stored(text: &str) -> Result<Operation, Invalid> {
        listed(OPERATIONS, text)
            .or_else(|| listed(LAB_OPERATIONS, text))
            .or_else(|| listed(RETIRED_OPERATIONS, text))
            .map(Operation)
            .ok_or(Invalid::Operation)
    }
}
listed_text!(ErrorCode, [ERROR_CODES], Invalid::ErrorCode);
listed_text!(RecoveryTag, [RECOVERY_TAGS], Invalid::Hint);
listed_text!(RuleName, [RULE_NAMES], Invalid::Match);
listed_text!(FlagName, [FLAG_NAMES], Invalid::PageFlags);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestOperation(&'static str);

impl RequestOperation {
    pub fn new(text: &str) -> Result<RequestOperation, Invalid> {
        listed(OPERATIONS, text)
            .or_else(|| listed(LAB_OPERATIONS, text))
            .or_else(|| listed(RETIRED_OPERATIONS, text))
            .or_else(|| (text == UNRECOGNIZED_OPERATION).then_some(UNRECOGNIZED_OPERATION))
            .map(RequestOperation)
            .ok_or(Invalid::Operation)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

macro_rules! checked_text {
    ($name:ident, $check:expr, $invalid:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(text: &str) -> Result<$name, Invalid> {
                let check: fn(&str) -> bool = $check;
                if check(text) {
                    Ok($name(text.to_owned()))
                } else {
                    Err($invalid)
                }
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

checked_text!(WorkspaceId, |text| !text.is_empty(), Invalid::Workspace);
checked_text!(
    Site,
    |text| {
        (1..=MAX_SITE_LENGTH).contains(&text.chars().count()) && !text.chars().any(is_python_space)
    },
    Invalid::Site
);
checked_text!(Vendor, |text| !text.is_empty(), Invalid::Match);
checked_text!(BrowserBuild, |text| !text.is_empty(), Invalid::Launch);
checked_text!(Addon, |text| !text.is_empty(), Invalid::Launch);
checked_text!(IdentityDigest, is_short_digest, Invalid::Launch);
checked_text!(
    LaunchId,
    |text| text == UNKNOWN_LAUNCH_CONFIG || is_short_digest(text),
    Invalid::LaunchId
);
checked_text!(SkillHash, is_short_digest, Invalid::SkillHash);
checked_text!(
    TabPseudonym,
    |text| {
        let mut bytes = text.bytes();
        bytes.next() == Some(b't')
            && bytes
                .next()
                .is_some_and(|byte| (b'1'..=b'9').contains(&byte))
            && text.len() <= 5
            && bytes.all(|byte| byte.is_ascii_digit())
    },
    Invalid::Tab
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NonNegative(i64);

impl NonNegative {
    pub fn new(value: i64, name: &'static str) -> Result<NonNegative, Invalid> {
        if value >= 0 {
            Ok(NonNegative(value))
        } else {
            Err(Invalid::Negative(name))
        }
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Uuid(u128);

impl Uuid {
    #[must_use]
    pub const fn from_u128(value: u128) -> Uuid {
        Uuid(value)
    }

    pub fn parse(text: &str) -> Option<Uuid> {
        let text = text.replace("urn:", "").replace("uuid:", "");
        let text = text.trim_matches(['{', '}']).replace('-', "");
        if text.chars().count() != 32 {
            return None;
        }
        python_hex(&text).map(Uuid)
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = format!("{:032x}", self.0);
        let (first, rest) = hex.split_at(8);
        let (second, rest) = rest.split_at(4);
        let (third, rest) = rest.split_at(4);
        let (fourth, fifth) = rest.split_at(4);
        write!(formatter, "{first}-{second}-{third}-{fourth}-{fifth}")
    }
}

fn python_hex(text: &str) -> Option<u128> {
    let ascii = text
        .chars()
        .map(|character| {
            if character.is_ascii() && character != '\u{7f}' {
                Some(character)
            } else if is_python_space(character) {
                Some(' ')
            } else {
                python_digit(character).and_then(|digit| char::from_digit(digit, 10))
            }
        })
        .collect::<Option<String>>()?;
    let spaced =
        |character: char| matches!(character, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r');
    let mut body = ascii.trim_matches(spaced);
    let negative = body.starts_with('-');
    body = body.strip_prefix(['+', '-']).unwrap_or(body);
    if let Some(after) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        body = after.strip_prefix('_').unwrap_or(after);
    }
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let value = body
        .chars()
        .filter(|character| *character != '_')
        .try_fold(0_u128, |total, character| {
            let digit = character.to_digit(16)?;
            total.checked_mul(16)?.checked_add(u128::from(digit))
        })?;
    (!negative || value == 0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retired_operation_stays_readable_in_stored_rows_only() {
        assert_eq!(Err(Invalid::Operation), Operation::new("page.login"));
        assert_eq!(
            "page.login",
            Operation::stored("page.login").unwrap().as_str()
        );
        assert_eq!(
            "page.login",
            RequestOperation::new("page.login").unwrap().as_str()
        );
    }

    #[test]
    fn a_lab_operation_is_journaled_beside_the_python_registrys() {
        assert_eq!("lab.open", Operation::new("lab.open").unwrap().as_str());
        assert_eq!(
            "lab.open",
            RequestOperation::new("lab.open").unwrap().as_str()
        );
        assert!(!OPERATIONS.contains(&"lab.open"));
        assert_eq!(Err(Invalid::Operation), Operation::new("lab.close"));
    }

    #[test]
    fn uuids_parse_as_python_reads_them() {
        let canonical = "11111111-1111-4111-8111-111111111111";
        for text in [
            canonical,
            "{11111111-1111-4111-8111-111111111111}",
            "urn:uuid:11111111111141118111111111111111",
            "-11111111-1111-4111-8111-111111111111",
            "\u{3000}0x_1111111111411181111111111111",
        ] {
            let parsed = Uuid::parse(text).map(|id| id.to_string());
            assert_eq!(
                text.starts_with('\u{3000}'),
                parsed.as_deref() != Some(canonical)
            );
            assert!(parsed.is_some(), "{text}");
        }
        for text in [
            "not-a-uuid",
            "1111111111114111811111111111111g",
            "+-11111111111141118111111111111",
        ] {
            assert_eq!(None, Uuid::parse(text), "{text}");
        }
    }
}
