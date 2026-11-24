use std::fmt;
use std::str::FromStr;

const ID_BYTES: usize = 16;
const ID_DIGITS: usize = ID_BYTES * 2;
const MAX_NAME_CHARACTERS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidArtifact {
    #[error("not an artifact identifier")]
    Identifier,
    #[error("not a safe artifact name")]
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactId([u8; ID_BYTES]);

impl ArtifactId {
    pub const DIGITS: usize = ID_DIGITS;

    #[must_use]
    pub const fn from_random(bytes: [u8; ID_BYTES]) -> Self {
        Self(bytes)
    }
}

fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

impl FromStr for ArtifactId {
    type Err = InvalidArtifact;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.as_bytes();
        if digits.len() != ID_DIGITS {
            return Err(InvalidArtifact::Identifier);
        }
        let mut bytes = [0; ID_BYTES];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
            let (Some(high), Some(low)) = (
                pair.first().copied().and_then(hex_value),
                pair.get(1).copied().and_then(hex_value),
            ) else {
                return Err(InvalidArtifact::Identifier);
            };
            *byte = high << 4 | low;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for ArtifactId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactName(String);

impl ArtifactName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_safe_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    bytes.len() <= MAX_NAME_CHARACTERS
        && first.is_ascii_alphanumeric()
        && last.is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl FromStr for ArtifactName {
    type Err = InvalidArtifact;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if is_safe_name(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidArtifact::Name)
        }
    }
}

impl fmt::Display for ArtifactName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactId, ArtifactName, InvalidArtifact};

    #[test]
    fn an_id_is_32_lowercase_hex_digits_and_prints_as_it_was_read() {
        let text = "0123456789abcdef0123456789abcdef";
        assert_eq!(text, text.parse::<ArtifactId>().unwrap().to_string());
        assert_eq!(
            "00ff00000000000000000000000000a0",
            ArtifactId::from_random([0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 160])
                .to_string()
        );
        for refused in [
            "",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "../0123456789abcdef0123456789abcd",
            "0123456789abcdef0123456789abcdeé",
        ] {
            assert_eq!(
                Err(InvalidArtifact::Identifier),
                refused.parse::<ArtifactId>(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_name_is_ascii_letters_digits_and_inner_dots_dashes_underscores() {
        for accepted in ["a", "statement-2026-03.csv", "A_b.c-9", &"x".repeat(100)] {
            assert_eq!(accepted, accepted.parse::<ArtifactName>().unwrap().as_str());
        }
        for refused in [
            "",
            ".profile",
            "a/b",
            "..",
            &"x".repeat(101),
            "report.",
            "é.txt",
            "a b",
            "-a",
        ] {
            assert_eq!(
                Err(InvalidArtifact::Name),
                refused.parse::<ArtifactName>(),
                "{refused}"
            );
        }
    }
}
